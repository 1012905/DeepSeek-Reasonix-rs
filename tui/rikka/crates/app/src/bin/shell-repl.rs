//! Headless shell driver: real adapter over channels, or a synthesized event
//! fixture. No terminal is entered.

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufRead};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tui_adapter::{AdapterHandle, AdapterOptions, AdapterSpec, start};
use tui_model::{
    AdapterEvent, AdapterInfo, AdapterRequest, CapabilitySet, EventNotification, PromptDelivery,
    RequestId, Seq, SessionId, SessionStatus, caps,
};
use tui_protocol::{Message, decode, method};
use tui_shell::{AppState, Retention, Shell, ShellChange};

const SETTLE: Duration = Duration::from_millis(40);
const OP_DEADLINE: Duration = Duration::from_secs(2);

struct Options {
    adapter: Option<(String, Vec<String>)>,
    script: Option<String>,
    events: Option<String>,
    smoke: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("shell-repl: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let options = parse_args(env::args().skip(1).collect())?;
    if options.smoke {
        smoke()?;
        return Ok(());
    }
    if let Some(path) = options.events {
        replay_events(&path)?;
        return Ok(());
    }
    let Some((program, args)) = options.adapter else {
        return Err("shell-repl needs --adapter, --events or --smoke".into());
    };
    let mut driver = Driver::spawn(program, args)?;
    if driver.shell.state.has(caps::SESSIONS_LIST) {
        let request = driver.shell.list_sessions()?;
        driver.send(request)?;
        driver.pump(OP_DEADLINE)?;
    }
    let script = options.script;
    match script {
        Some(path) => {
            let file = fs::File::open(&path)?;
            for (index, line) in io::BufReader::new(file).lines().enumerate() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                run_op(&mut driver, index + 1, &line)?;
                if driver.quit {
                    break;
                }
            }
        }
        None => {
            println!("shell-repl connected; type JSON ops, one per line");
            for (index, line) in io::stdin().lock().lines().enumerate() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                run_op(&mut driver, index + 1, &line)?;
                if driver.quit {
                    break;
                }
            }
        }
    }
    driver.shutdown();
    Ok(())
}

fn parse_args(args: Vec<String>) -> Result<Options, String> {
    let mut adapter = None;
    let mut script = None;
    let mut events = None;
    let mut smoke = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--smoke" => smoke = true,
            "--adapter" => {
                index += 1;
                let program = args
                    .get(index)
                    .ok_or_else(|| "--adapter requires a program".to_owned())?
                    .clone();
                let mut rest = Vec::new();
                index += 1;
                if args.get(index).map(String::as_str) == Some("--") {
                    index += 1;
                    rest.extend(args[index..].iter().cloned());
                    index = args.len();
                }
                adapter = Some((program, rest));
                continue;
            }
            "--script" => {
                index += 1;
                script = Some(
                    args.get(index)
                        .ok_or_else(|| "--script requires a path".to_owned())?
                        .clone(),
                );
            }
            "--events" => {
                index += 1;
                events = Some(
                    args.get(index)
                        .ok_or_else(|| "--events requires a path".to_owned())?
                        .clone(),
                );
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
        index += 1;
    }
    if smoke && (adapter.is_some() || script.is_some() || events.is_some()) {
        return Err("--smoke cannot be combined with adapter/script/events".to_owned());
    }
    Ok(Options {
        adapter,
        script,
        events,
        smoke,
    })
}

struct Driver {
    handle: AdapterHandle,
    shell: Shell,
    quit: bool,
}

impl Driver {
    fn spawn(program: String, args: Vec<String>) -> Result<Self, Box<dyn Error>> {
        let handle = start(
            &AdapterSpec::new(program).with_args(args),
            AdapterOptions::default(),
        )?;
        let shell = Shell::new(handle.info.clone(), handle.capabilities.clone());
        Ok(Self {
            handle,
            shell,
            quit: false,
        })
    }

    fn send(&mut self, request: AdapterRequest) -> Result<(), String> {
        self.handle
            .commands
            .send(request)
            .map_err(|_| "adapter command channel is closed".to_owned())
    }

    fn apply_event(&mut self, notification: EventNotification) -> Result<bool, String> {
        let session = notification.event.session_id().cloned();
        let change = self.shell.apply_event(notification);
        self.apply_change(change)?;
        if let Some(session) = session {
            self.handle.ack(&session);
        }
        Ok(true)
    }

    fn apply_reply(&mut self, reply: tui_model::AdapterReplyEnvelope) -> Result<bool, String> {
        let change = self.shell.apply_reply(reply);
        self.apply_change(change)?;
        Ok(true)
    }

    fn apply_change(&mut self, change: ShellChange) -> Result<(), String> {
        for request in change.commands {
            self.send(request)?;
        }
        if let Some(error) = change.last_error {
            eprintln!("shell-repl: {error}");
        }
        Ok(())
    }

    fn pump(&mut self, deadline: Duration) -> Result<(), String> {
        let start = Instant::now();
        let mut last = Instant::now();
        loop {
            let now = Instant::now();
            self.handle.expire(now);
            let mut activity = false;
            while let Ok(notification) = self.handle.events.try_recv() {
                self.apply_event(notification)?;
                activity = true;
            }
            while let Ok(reply) = self.handle.replies.try_recv() {
                self.apply_reply(reply)?;
                activity = true;
            }
            if activity {
                last = now;
            }
            if now.duration_since(start) >= deadline {
                return Ok(());
            }
            if now.duration_since(last) >= SETTLE {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn await_status(&mut self, session: &SessionId, status: SessionStatus) -> Result<(), String> {
        let deadline = Instant::now() + OP_DEADLINE;
        while Instant::now() < deadline {
            self.pump(Duration::from_millis(80))?;
            let current = self
                .shell
                .state
                .sessions
                .get(session)
                .map(|entry| entry.meta.status);
            if current == Some(status) {
                return Ok(());
            }
        }
        Err(format!("session `{session}` did not reach {status:?}"))
    }

    fn shutdown(&mut self) {
        self.handle.request_shutdown();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            while let Ok(notification) = self.handle.events.try_recv() {
                let session = notification.event.session_id().cloned();
                let _ = self.shell.apply_event(notification);
                if let Some(session) = session {
                    self.handle.ack(&session);
                }
            }
            if self.shell.state.adapter_exited.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        self.handle.kill();
    }
}

fn run_op(driver: &mut Driver, line: usize, text: &str) -> Result<(), Box<dyn Error>> {
    let value: Value = serde_json::from_str(text)
        .map_err(|error| format!("line {line}: invalid JSON: {error}"))?;
    let op = value
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("line {line}: missing op"))?;
    println!("STEP {line} {op}");
    match op {
        "list" => {
            let request = driver.shell.list_sessions()?;
            driver.send(request)?;
        }
        "create" => {
            let request = driver.shell.create_session(
                value.get("cwd").and_then(Value::as_str).map(str::to_owned),
                value
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                value
                    .get("agent")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                value
                    .get("effort")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            )?;
            driver.send(request)?;
        }
        "attach" => {
            let session = session_arg(&value)?;
            for request in driver.shell.attach(&session)? {
                driver.send(request)?;
            }
        }
        "prompt" => {
            let session = session_arg(&value)?;
            let text = value
                .get("text")
                .and_then(Value::as_str)
                .ok_or("prompt requires text")?
                .to_owned();
            let delivery = value
                .get("delivery")
                .cloned()
                .map(serde_json::from_value::<PromptDelivery>)
                .transpose()?
                .unwrap_or(PromptDelivery::Steer);
            let request = driver.shell.prompt(&session, text, delivery, Vec::new())?;
            driver.send(request)?;
            if value.get("wait").and_then(Value::as_bool).unwrap_or(true) {
                driver.await_status(&session, SessionStatus::Idle)?;
            }
        }
        "interrupt" => {
            let session = session_arg(&value)?;
            let keep_queue = value
                .get("keep_queue")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let request = driver.shell.interrupt(&session, keep_queue)?;
            driver.send(request)?;
        }
        "compact" => {
            let session = session_arg(&value)?;
            let delivery = value
                .get("delivery")
                .cloned()
                .map(serde_json::from_value::<PromptDelivery>)
                .transpose()?
                .unwrap_or(PromptDelivery::Steer);
            let request = driver.shell.compact(&session, delivery)?;
            driver.send(request)?;
        }
        "respond" => {
            let session = session_arg(&value)?;
            let request = value
                .get("request")
                .and_then(Value::as_str)
                .ok_or("respond requires request")?;
            let request = RequestId::new(request);
            let response = value
                .get("value")
                .cloned()
                .ok_or("respond requires value")?;
            let command = driver.shell.respond(&session, &request, response)?;
            driver.send(command)?;
        }
        "dismiss" => {
            let session = session_arg(&value)?;
            let request = value
                .get("request")
                .and_then(Value::as_str)
                .ok_or("dismiss requires request")?;
            let request = RequestId::new(request);
            let command = driver.shell.dismiss(&session, &request)?;
            driver.send(command)?;
        }
        "invoke" => {
            let session = session_arg(&value)?;
            let command = value
                .get("command")
                .and_then(Value::as_str)
                .ok_or("invoke requires command")?
                .to_owned();
            let args = value
                .get("args")
                .and_then(Value::as_array)
                .map(|args| {
                    args.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let request = driver.shell.invoke(&session, command, args)?;
            driver.send(request)?;
        }
        "skill" => {
            let session = session_arg(&value)?;
            let skill = value
                .get("skill")
                .and_then(Value::as_str)
                .ok_or("skill requires skill")?
                .to_owned();
            let text = value
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let delivery = value
                .get("delivery")
                .cloned()
                .map(serde_json::from_value::<PromptDelivery>)
                .transpose()?
                .unwrap_or(PromptDelivery::Steer);
            let request = driver.shell.skill_invoke(&session, skill, text, delivery)?;
            driver.send(request)?;
            if value.get("wait").and_then(Value::as_bool).unwrap_or(true) {
                driver.await_status(&session, SessionStatus::Idle)?;
            }
        }
        "await" => {
            let session = session_arg(&value)?;
            let status = match value
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("idle")
            {
                "idle" => SessionStatus::Idle,
                "working" => SessionStatus::Working,
                "waiting" => SessionStatus::Waiting,
                "error" => SessionStatus::Error,
                other => return Err(format!("unknown status `{other}`").into()),
            };
            driver.await_status(&session, status)?;
        }
        "inject" => {
            // 调试口：清单可以直接写在脚本里，省得为一次手工验证造配置文件
            if value.get("mcp").is_some() || value.get("roots").is_some() {
                let mcp: Vec<tui_model::McpServerSpec> = value
                    .get("mcp")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()?
                    .unwrap_or_default();
                let roots: Vec<String> = value
                    .get("roots")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()?
                    .unwrap_or_default();
                driver.shell.set_inject_catalog(mcp, roots);
            }
            let requests = driver.shell.ensure_inject();
            if requests.is_empty() {
                println!("INJECT nothing-to-do");
            }
            for request in requests {
                driver.send(request)?;
            }
        }
        "mount" => {
            let path = value
                .get("path")
                .and_then(Value::as_str)
                .ok_or("mount requires path")?
                .to_owned();
            let mounted = value
                .get("mounted")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let request = driver.shell.mount_skill(path, mounted)?;
            driver.send(request)?;
        }
        "snapshot" => {}
        "quit" => {
            driver.shutdown();
            driver.quit = true;
            return Ok(());
        }
        other => return Err(format!("unknown op `{other}`").into()),
    }
    driver.pump(OP_DEADLINE)?;
    println!("STATE {}", snapshot(&driver.shell.state));
    Ok(())
}

fn session_arg(value: &Value) -> Result<SessionId, String> {
    value
        .get("session")
        .and_then(Value::as_str)
        .map(SessionId::new)
        .ok_or_else(|| "missing session".to_owned())
}

fn snapshot(state: &AppState) -> Value {
    let sessions: Vec<Value> = state
        .sessions
        .iter()
        .map(|entry| {
            json!({
                "id": entry.meta.id.as_str(),
                "title": entry.meta.title,
                "status": entry.meta.status,
                "retention": match entry.retention {
                    Retention::Full => "full",
                    Retention::Summary => "summary",
                },
                "unread": entry.unread,
                "pending": entry.pending_requests.len(),
                "last_seq": entry.last_seq.0,
                "gaps": entry.gaps,
                "incomplete": entry.incomplete,
                "turns": entry.projection.as_ref().map(|projection| projection.turns.len()).unwrap_or(0),
                "items": entry.projection.as_ref().map(|projection| projection.items).unwrap_or(0),
                "truncated_turns": entry.projection.as_ref().map(|projection| projection.truncated_turns).unwrap_or(0),
            })
        })
        .collect();
    json!({
        "adapter": state.adapter.name,
        "capabilities": state.resolved.effective().len(),
        "attached": state
            .sessions
            .attached()
            .iter()
            .map(SessionId::as_str)
            .collect::<Vec<_>>(),
        "sessions": sessions,
        "attention": state.attention.len(),
        "suspend": state.suspend.as_ref().map(|notice| json!({
            "id": notice.id,
            "title": notice.title,
            "text": notice.text,
        })),
        "exit_request": state.exit_request.as_ref().map(|notice| json!({
            "id": notice.id,
            "title": notice.title,
            "text": notice.text,
        })),
        "last_notice": state.last_notice.clone(),
        "last_error": state.last_error.as_ref().map(|error| error.message.clone()),
        "inject": {
            "catalog": state.inject.mcp.iter().map(|server| server.id.as_str()).collect::<Vec<_>>(),
            "roots": state.inject.roots,
            "mcp": state.inject.mcp_state.iter().map(|row| json!({
                "id": row.id,
                "status": format!("{:?}", row.status).to_lowercase(),
                "tools": row.tools,
                "error": row.error,
            })).collect::<Vec<_>>(),
            "awaiting": state.inject.awaiting(),
            "error": state.inject.error.as_ref().map(|error| error.message.clone()),
        },
        "exited": state.adapter_exited,
    })
}

fn replay_events(path: &str) -> Result<(), Box<dyn Error>> {
    let mut shell = Shell::new(
        AdapterInfo {
            id: "fixture".to_owned(),
            name: "Fixture".to_owned(),
            version: "0.1.0".to_owned(),
        },
        CapabilitySet::new(),
    );
    let file = fs::File::open(path)?;
    for line in io::BufReader::new(file).lines() {
        let line = line?;
        let message = decode(&line)?;
        let Message::Notification {
            method: name,
            params,
        } = message
        else {
            continue;
        };
        if name != method::EVENT {
            continue;
        }
        let notification: EventNotification = serde_json::from_value(params)?;
        let change = shell.apply_event(notification);
        for request in change.commands {
            eprintln!("shell-repl: fixture produced a command: {request:?}");
        }
    }
    println!("STATE {}", snapshot(shell.state()));
    Ok(())
}

fn apply_at(shell: &mut Shell, seq: u64, event: AdapterEvent) {
    let change = shell.apply_event(EventNotification::session(Seq(seq), event));
    assert!(change.commands.is_empty(), "smoke must not spawn commands");
}

fn smoke() -> Result<(), Box<dyn Error>> {
    let mut shell = Shell::new(
        AdapterInfo {
            id: "mock".to_owned(),
            name: "Mock".to_owned(),
            version: "0.1.0".to_owned(),
        },
        CapabilitySet::new()
            .with(caps::CHAT_STREAM)
            .with(caps::PROMPT_SEND)
            .with(caps::PROMPT_DELIVERY)
            .with(caps::SESSIONS_CREATE)
            .with(caps::SESSIONS_LIST)
            .with(caps::SESSIONS_INTERRUPT)
            .with(caps::INTERACTION_APPROVALS)
            .with(caps::TASKS_TODOS)
            .with(caps::TASKS_SUBAGENTS)
            .with(caps::STATUS_FIELDS),
    );
    let session = SessionId::new("s-1");
    apply_at(
        &mut shell,
        1,
        AdapterEvent::SessionCreated {
            meta: tui_model::SessionMeta {
                id: session.clone(),
                title: "Smoke".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session)?;
    let turn = tui_model::TurnId::new("t-1");
    apply_at(
        &mut shell,
        2,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply_at(
        &mut shell,
        3,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: "hello".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    apply_at(
        &mut shell,
        4,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn,
            seq: Seq(4),
            block: tui_model::ContentBlock::Text {
                text: "world".to_owned(),
            },
        },
    );
    assert!(matches!(
        &shell.state.sessions.get(&session).unwrap().projection.as_ref().unwrap().turns[0].items[1],
        tui_shell::TranscriptItem::Text { text } if text == "world"
    ));
    apply_at(
        &mut shell,
        5,
        AdapterEvent::StatusFields {
            session: session.clone(),
            fields: vec![tui_model::StatusField {
                id: "model".to_owned(),
                label: "model".to_owned(),
                value: "mock-1".to_owned(),
                tone: tui_model::StatusTone::Accent,
                priority: 4,
            }],
        },
    );
    apply_at(
        &mut shell,
        6,
        AdapterEvent::Todos {
            session: session.clone(),
            todos: vec![tui_model::TodoItem {
                id: "todo-1".to_owned(),
                content: "smoke".to_owned(),
                status: tui_model::TodoStatus::Completed,
                active_form: None,
            }],
        },
    );
    apply_at(
        &mut shell,
        7,
        AdapterEvent::Subagents {
            session: session.clone(),
            subagents: vec![tui_model::SubagentState {
                id: "sub-1".to_owned(),
                parent_call_id: None,
                title: "smoke".to_owned(),
                status: tui_model::SubagentStatus::Completed,
                summary: None,
            }],
        },
    );
    let entry = shell.state.sessions.get(&session).unwrap();
    assert_eq!(entry.status_fields[0].value, "mock-1");
    assert_eq!(entry.todos[0].status, tui_model::TodoStatus::Completed);
    assert_eq!(
        entry.subagents[0].status,
        tui_model::SubagentStatus::Completed
    );
    // 三类事件只落会话状态，不进 transcript
    let projection = entry.projection.as_ref().unwrap();
    assert_eq!(projection.turns.len(), 1);
    assert_eq!(projection.turns[0].items.len(), 2);

    apply_at(
        &mut shell,
        8,
        AdapterEvent::Request {
            session: session.clone(),
            request: tui_model::UiRequest {
                id: RequestId::new("r-1"),
                kind: tui_model::RequestKind::Approval,
                title: "Approve".to_owned(),
                body: "Allow?".to_owned(),
                options: Vec::new(),
                custom: false,
                fields: Vec::new(),
                expires_at_ms: None,
            },
        },
    );
    assert!(
        shell
            .state
            .sessions
            .get(&session)
            .unwrap()
            .pending_requests
            .contains_key(&RequestId::new("r-1"))
    );
    apply_at(
        &mut shell,
        9,
        AdapterEvent::RequestResolved {
            session: session.clone(),
            request: RequestId::new("r-1"),
            value: json!({"allow": true}),
        },
    );
    assert!(
        !shell
            .state
            .sessions
            .get(&session)
            .unwrap()
            .pending_requests
            .contains_key(&RequestId::new("r-1"))
    );
    println!("SHELL_SMOKE ok");
    Ok(())
}
