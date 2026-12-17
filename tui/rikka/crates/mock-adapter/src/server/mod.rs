//! Mock adapter server: sessions, deterministic turns, event replay and flow control.

mod blob;
mod catalog;
mod fixtures;
mod flow;
mod goal;
mod manage;
mod mcp;
mod prompt;
mod session;
mod skills;
mod state;
mod turn;
mod writer;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tui_model::{AdapterError, AdapterInfo, ErrorCode, RequestId, SessionId, TurnId};
use tui_protocol::{
    EventNotification, InitializeParams, InitializeResult, Limits, Message, ProtocolVersion,
    ResponseError, decode, error_code, method,
};

use crate::profile;
use crate::{Config, Fault};

use self::state::State;
use self::turn::{Script, run_turn};
use self::writer::{Writer, spawn_writer};

pub fn serve(config: &Config) -> Result<(), Box<dyn std::error::Error>> {
    let (writer, writer_handle) = spawn_writer()?;
    let server = Server::new(config.clone(), writer);
    let stdin = io::stdin();
    let mut fatal: Option<ResponseError> = None;
    let mut exit_code: Option<i32> = None;

    for line in stdin.lock().lines() {
        let line = line?;
        let message = match decode(&line) {
            Ok(message) => message,
            Err(error) => {
                server.send_message(error.to_response(None));
                continue;
            }
        };
        let Message::Request {
            id,
            method: method_name,
            params,
        } = message
        else {
            continue;
        };

        match server.handle_request(id.clone(), &method_name, params) {
            Ok(Control::Reply { result, after }) => {
                server.send_message(Message::response(id, result));
                server.run_after(after);
                if method_name == method::INITIALIZE
                    && matches!(server.fault(), Some(Fault::BadFrame))
                {
                    server.send_raw("not json");
                }
            }
            Ok(Control::Exit {
                result,
                after,
                code,
            }) => {
                server.send_message(Message::response(id, result));
                server.run_after(after);
                exit_code = Some(code);
                break;
            }
            Ok(Control::Hang) => loop {
                thread::sleep(Duration::from_millis(500));
            },
            Ok(Control::Shutdown) => {
                server.send_message(Message::response(id, Value::Null));
                break;
            }
            Ok(Control::Fatal(error)) => {
                server.send_message(Message::error_with_data(
                    Some(id),
                    error.code,
                    error.message.clone(),
                    error.data.clone(),
                ));
                fatal = Some(error);
                break;
            }
            Err(error) => {
                server.send_message(Message::error_with_data(
                    Some(id),
                    error.code,
                    error.message,
                    error.data,
                ));
            }
        }
    }

    server.writer.stop();
    let _ = writer_handle.join();

    if let Some(code) = exit_code {
        std::process::exit(code);
    }

    if let Some(error) = fatal {
        Err(format!("handshake failed: {}", error.message).into())
    } else {
        Ok(())
    }
}

struct Server {
    config: Config,
    writer: Writer,
    state: Arc<Mutex<State>>,
    pause: Arc<Condvar>,
    adapter: AdapterInfo,
    limits: Limits,
}

enum Control {
    Reply {
        result: Value,
        after: Vec<After>,
    },
    Exit {
        result: Value,
        after: Vec<After>,
        code: i32,
    },
    Hang,
    Shutdown,
    Fatal(ResponseError),
}

enum After {
    Event(EventNotification),
    SpawnTurn {
        session: SessionId,
        turn: TurnId,
        text: String,
        attachments: Vec<tui_model::BlobRef>,
        script: Script,
    },
}

impl Server {
    fn new(config: Config, writer: Writer) -> Self {
        let capabilities = profile::capabilities(config.profile, &config.disabled);
        let mut limits = Limits::default();
        if let Some(limit) = config.inflight_limit {
            limits.max_inflight_events_per_session = limit;
        }
        Self {
            config,
            writer,
            state: Arc::new(Mutex::new(State {
                capabilities,
                sessions: BTreeMap::new(),
                replay: BTreeMap::new(),
                seqs: BTreeMap::new(),
                providers: fixtures::mock_providers(),
                mcp: Vec::new(),
                skills: fixtures::mock_skills(),
                skill_roots: BTreeSet::new(),
                next_session: 0,
                next_compaction: 0,
                next_turn: 0,
                next_request: 0,
                next_goal: 0,
                pending: BTreeMap::new(),
                paused: BTreeSet::new(),
                cancelled: BTreeMap::new(),
            })),
            pause: Arc::new(Condvar::new()),
            adapter: AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock Adapter".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
            },
            limits,
        }
    }

    fn send_message(&self, message: Message) {
        self.writer.send(message);
    }

    fn send_raw(&self, line: impl Into<String>) {
        self.writer.send_raw(line);
    }

    fn fault(&self) -> Option<Fault> {
        self.config.fault
    }

    fn send_event(&self, event: EventNotification) {
        let params = serde_json::to_value(&event).expect("event notification serializes");
        self.writer
            .send(Message::notification(method::EVENT, params));
    }

    fn run_after(&self, after: Vec<After>) {
        for action in after {
            match action {
                After::Event(event) => self.send_event(event),
                After::SpawnTurn {
                    session,
                    turn,
                    text,
                    attachments,
                    script,
                } => self.spawn_turn(session, turn, text, attachments, script),
            }
        }
    }

    fn spawn_turn(
        &self,
        session: SessionId,
        turn: TurnId,
        text: String,
        attachments: Vec<tui_model::BlobRef>,
        script: Script,
    ) {
        let state = Arc::clone(&self.state);
        let pause = Arc::clone(&self.pause);
        let writer = self.writer.clone();
        let config = self.config.clone();
        thread::spawn(move || {
            run_turn(
                &state,
                &pause,
                &writer,
                &config,
                session,
                turn,
                text,
                attachments,
                script,
            );
        });
    }

    fn handle_request(
        &self,
        id: RequestId,
        method_name: &str,
        params: Value,
    ) -> Result<Control, ResponseError> {
        match method_name {
            method::INITIALIZE => self.initialize(params),
            method::SHUTDOWN => Ok(Control::Shutdown),
            method::SESSION_CREATE => self.session_create(params),
            method::SESSION_LIST => self.session_list(params),
            method::MODELS_LIST => self.models_list(params),
            method::MODEL_SET => self.model_set(params),
            method::EFFORT_SET => self.effort_set(params),
            method::MANAGE_SUPPORT => self.manage_support(params),
            method::PROVIDERS_LIST => self.providers_list(params),
            method::PROVIDER_SAVE => self.provider_save(params),
            method::PROVIDER_REMOVE => self.provider_remove(params),
            method::PROVIDER_PROBE => self.provider_probe(params),
            method::MODEL_SAVE => self.model_save(params),
            method::AGENTS_LIST => self.agents_list(params),
            method::AGENT_SET => self.agent_set(params),
            method::PERMISSION_SET => self.permission_set(params),
            method::SESSION_ATTACH => self.session_attach(params),
            method::SESSION_FORK => self.session_fork(params),
            method::SESSION_REWIND => self.session_rewind(params),
            method::SESSION_INTERRUPT => self.session_interrupt(params),
            method::SESSION_RENAME => self.session_rename(params),
            method::SESSION_DELETE => self.session_delete(params),
            method::PROMPT => self.prompt(params),
            method::SESSION_COMPACT => self.session_compact(params),
            method::COMMAND_INVOKE => self.command_invoke(params),
            method::COMMANDS_LIST => self.commands_list(params),
            method::SKILLS_LIST => self.skills_list(params),
            method::SKILL_INVOKE => self.skill_invoke(params),
            method::SKILL_SAVE => self.skill_save(params),
            method::SKILL_REMOVE => self.skill_remove(params),
            method::SKILL_ENABLED => self.skill_enabled(params),
            method::SKILL_MOUNT => self.mount_skill(params),
            method::MCP_LIST => self.mcp_list(params),
            method::MCP_APPLY => self.mcp_apply(params),
            method::GOAL_SET => self.goal_set(params),
            method::GOAL_PAUSE => self.goal_pause(params),
            method::GOAL_RESUME => self.goal_resume(params),
            method::GOAL_CLEAR => self.goal_clear(params),
            method::FILES_COMPLETE => self.files_complete(params),
            method::BLOB_GET => self.blob_get(params),
            method::BLOB_PUT => self.blob_put(params),
            method::UI_RESPONSE => self.ui_response(params),
            method::UI_DISMISS => self.ui_dismiss(params),
            method::FLOW_PAUSE => self.flow_pause(params),
            method::FLOW_RESUME => self.flow_resume(params),
            other => {
                let _ = id;
                Err(ResponseError::new(
                    error_code::METHOD_NOT_FOUND,
                    format!("unknown method `{other}`"),
                ))
            }
        }
    }

    fn initialize(&self, params: Value) -> Result<Control, ResponseError> {
        let params: InitializeParams = decode_params(params)?;
        let local = ProtocolVersion::CURRENT;
        if !local.is_compatible_with(params.protocol) {
            return Ok(Control::Fatal(ResponseError::with_data(
                error_code::INCOMPATIBLE_VERSION,
                format!(
                    "protocol major {} is not supported (need {})",
                    params.protocol.major, local.major
                ),
                json!({ "peer": params.protocol, "local": local }),
            )));
        }

        if matches!(self.fault(), Some(Fault::HangInit)) {
            return Ok(Control::Hang);
        }

        let capabilities = self.state.lock().unwrap().capabilities.clone();
        let protocol = if matches!(self.fault(), Some(Fault::MajorMismatch)) {
            ProtocolVersion { major: 3, minor: 0 }
        } else {
            local
        };
        let result = to_value(&InitializeResult {
            protocol,
            adapter: self.adapter.clone(),
            capabilities,
            limits: self.limits,
        });
        if matches!(self.fault(), Some(Fault::CrashAfterInit)) {
            return Ok(Control::Exit {
                result,
                after: Vec::new(),
                code: 3,
            });
        }
        Ok(reply(result, Vec::new()))
    }

    fn require_cap(
        &self,
        capability: &str,
        session: Option<&SessionId>,
    ) -> Result<(), ResponseError> {
        let state = self.state.lock().unwrap();
        if state.capabilities.contains(capability) {
            Ok(())
        } else {
            Err(ResponseError::capability_unavailable(
                profile::missing_capability(capability, session),
            ))
        }
    }

    fn session_missing(&self, session: &SessionId) -> bool {
        !self.state.lock().unwrap().sessions.contains_key(session)
    }
}

fn decode_params<T: DeserializeOwned>(params: Value) -> Result<T, ResponseError> {
    serde_json::from_value(params)
        .map_err(|error| ResponseError::new(error_code::INVALID_PARAMS, error.to_string()))
}

fn to_value<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("response serializes")
}

fn reply(result: Value, after: Vec<After>) -> Control {
    Control::Reply { result, after }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn cancelled_error(session: &SessionId, turn: &TurnId) -> AdapterError {
    AdapterError {
        code: ErrorCode::Cancelled,
        message: "turn cancelled".to_owned(),
        retryable: false,
        session: Some(session.clone()),
        turn: Some(turn.clone()),
    }
}

fn unknown_session(session: &SessionId) -> ResponseError {
    business_error(
        format!("unknown session `{session}`"),
        Some(session.clone()),
    )
}

/// 目录里该模型声明的档位；不在其中就按非法参数拒掉，与真实适配器一致
fn check_effort(model: &tui_model::ModelSpec, effort: &str) -> Result<(), ResponseError> {
    if model.efforts.iter().any(|level| level == effort) {
        Ok(())
    } else {
        Err(ResponseError::new(
            error_code::INVALID_PARAMS,
            format!("model `{}` has no thinking level `{effort}`", model.id),
        ))
    }
}

fn business_error(message: impl Into<String>, session: Option<SessionId>) -> ResponseError {
    ResponseError::business(AdapterError {
        code: ErrorCode::Protocol,
        message: message.into(),
        retryable: false,
        session,
        turn: None,
    })
}
