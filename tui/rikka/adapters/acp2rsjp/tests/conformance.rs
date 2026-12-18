//! S2 适配器层验收：用真实子进程跑握手、会话、回合、审批、取消与错误码

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const TIMEOUT: Duration = Duration::from_secs(5);

fn fixture(name: &str) -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    inbox: Vec<Value>,
    cwd: String,
}

impl Client {
    fn spawn(script: &str) -> Self {
        Self::spawn_with(script, 800, 200)
    }

    fn spawn_with(script: &str, create_timeout_ms: u64, shutdown_grace_ms: u64) -> Self {
        Self::spawn_with_extra(script, create_timeout_ms, shutdown_grace_ms, &[])
    }

    fn spawn_extra(script: &str, extra: &[&str]) -> Self {
        Self::spawn_with_extra(script, 800, 200, extra)
    }

    fn spawn_with_extra(
        script: &str,
        create_timeout_ms: u64,
        shutdown_grace_ms: u64,
        extra: &[&str],
    ) -> Self {
        Self::spawn_mode(script, create_timeout_ms, shutdown_grace_ms, extra, false)
    }

    /// 保留启动探测：脚本要先给探测会话留一条 `session/new`
    fn spawn_probe(script: &str) -> Self {
        Self::spawn_mode(script, 800, 200, &[], true)
    }

    fn spawn_mode(
        script: &str,
        create_timeout_ms: u64,
        shutdown_grace_ms: u64,
        extra: &[&str],
        probe: bool,
    ) -> Self {
        let cwd = std::env::temp_dir();
        let mut args = vec![
            "--serve".to_owned(),
            "--agent".to_owned(),
            env!("CARGO_BIN_EXE_fake-acp-agent").to_owned(),
            "--cwd".to_owned(),
            cwd.to_string_lossy().into_owned(),
            "--create-timeout-ms".to_owned(),
            create_timeout_ms.to_string(),
            "--cancel-grace-ms".to_owned(),
            "500".to_owned(),
            "--permission-timeout-ms".to_owned(),
            "1000".to_owned(),
            "--shutdown-grace-ms".to_owned(),
            shutdown_grace_ms.to_string(),
        ];
        if !probe {
            args.push("--no-catalog-probe".to_owned());
        }
        args.extend(extra.iter().map(|value| (*value).to_owned()));
        args.push("--".to_owned());
        args.push(fixture(script));
        Self::launch(args, cwd)
    }

    fn launch(args: Vec<String>, cwd: PathBuf) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_acp2rsjp"))
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn acp2rsjp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");
        thread::spawn(move || {
            let _ = BufReader::new(stderr).lines().count();
        });
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else {
                    break;
                };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            inbox: Vec::new(),
            cwd: cwd.to_string_lossy().into_owned(),
        }
    }

    fn send_raw(&mut self, line: &str) {
        self.stdin.write_all(line.as_bytes()).unwrap();
        self.stdin.write_all(b"\n").unwrap();
        self.stdin.flush().unwrap();
    }

    fn send(&mut self, id: &str, method: &str, params: Value) {
        let value = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.send_raw(&value.to_string());
    }

    fn call(&mut self, id: &str, method: &str, params: Value) -> Result<Value, Value> {
        self.send(id, method, params);
        let id = id.to_owned();
        let value = self
            .take_match(TIMEOUT, |value| {
                if value.get("id").and_then(Value::as_str) == Some(id.as_str())
                    && value.get("method").is_none()
                {
                    Some(value.clone())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| panic!("no response for `{id}`"));
        if let Some(error) = value.get("error") {
            return Err(error.clone());
        }
        Ok(value.get("result").cloned().unwrap_or(Value::Null))
    }

    fn initialize(&mut self) -> Value {
        self.call(
            "init",
            "initialize",
            json!({
                "protocol": {"major": 2, "minor": 0},
                "client": {"name": "conformance", "version": "0.1.0"},
                "limits": {"max_inflight_events_per_session": 64, "max_blob_bytes": 16777216}
            }),
        )
        .expect("initialize")
    }

    fn create(&mut self, id: &str) -> Value {
        let cwd = self.cwd.clone();
        self.call(id, "session.create", json!({ "cwd": cwd }))
            .expect("session.create")
    }

    fn prompt(&mut self, id: &str, session: &str, text: &str) -> Value {
        self.call(
            id,
            "prompt",
            json!({ "session": session, "text": text, "delivery": "follow_up" }),
        )
        .expect("prompt")
    }

    fn wait_event<F>(&mut self, mut predicate: F) -> Value
    where
        F: FnMut(&Value) -> bool,
    {
        self.take_match(TIMEOUT, |value| {
            event_of(value).filter(|event| predicate(event))
        })
        .unwrap_or_else(|| panic!("no matching event"))
    }

    fn wait_kind(&mut self, kind: &str) -> Value {
        self.wait_event(|event| event["kind"].as_str() == Some(kind))
    }

    fn collect_until<F>(&mut self, mut done: F, timeout: Duration) -> Vec<Value>
    where
        F: FnMut(&Value) -> bool,
    {
        let mut events = Vec::new();
        let deadline = Instant::now() + timeout;
        loop {
            let mut index = 0;
            while index < self.inbox.len() {
                if event_of(&self.inbox[index]).is_some() {
                    let value = self.inbox.remove(index);
                    let event = event_of(&value).expect("event");
                    let is_done = done(&event);
                    events.push(event);
                    if is_done {
                        return events;
                    }
                } else {
                    index += 1;
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return events;
            }
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    let value: Value = serde_json::from_str(&line).expect("adapter frame");
                    if let Some(event) = event_of(&value) {
                        let is_done = done(&event);
                        events.push(event);
                        if is_done {
                            return events;
                        }
                    } else {
                        self.inbox.push(value);
                    }
                }
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                    return events;
                }
            }
        }
    }

    fn collect_events(&mut self, duration: Duration) -> Vec<Value> {
        let mut events = Vec::new();
        self.inbox.retain(|value| match event_of(value) {
            Some(event) => {
                events.push(event);
                false
            }
            None => true,
        });
        let deadline = Instant::now() + duration;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return events;
            }
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    let value: Value = serde_json::from_str(&line).expect("adapter frame");
                    if let Some(event) = event_of(&value) {
                        events.push(event);
                    } else {
                        self.inbox.push(value);
                    }
                }
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                    return events;
                }
            }
        }
    }

    fn take_match<T, F>(&mut self, timeout: Duration, mut select: F) -> Option<T>
    where
        F: FnMut(&Value) -> Option<T>,
    {
        if let Some(index) = self.inbox.iter().position(|value| select(value).is_some()) {
            let value = self.inbox.remove(index);
            return select(&value);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    let value: Value = serde_json::from_str(&line).expect("adapter frame");
                    if let Some(found) = select(&value) {
                        return Some(found);
                    }
                    self.inbox.push(value);
                }
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                    return None;
                }
            }
        }
    }

    fn shutdown(&mut self) -> i32 {
        let result = self.call("shutdown", "shutdown", json!({}));
        assert!(result.is_ok(), "shutdown failed: {result:?}");
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "adapter did not exit");
            match self.lines.recv_timeout(remaining) {
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => panic!("adapter did not close stdout"),
            }
        }
        let status = self.child.wait().expect("wait for adapter");
        status.code().unwrap_or(-1)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 取出事件本体，并把信封上的 `seq`/`at_ms` 带进副本，断言时少拆一层
fn event_of(value: &Value) -> Option<Value> {
    if value.get("method").and_then(Value::as_str) != Some("event") {
        return None;
    }
    let params = value.get("params")?;
    let mut event = params.get("event")?.clone();
    if let Some(seq) = params.get("seq") {
        event["seq"] = seq.clone();
    }
    if let Some(at_ms) = params.get("at_ms") {
        event["at_ms"] = at_ms.clone();
    }
    Some(event)
}

fn seq_of(event: &Value) -> Option<u64> {
    event.get("seq").and_then(Value::as_u64)
}

fn event_seq(value: &Value) -> Option<u64> {
    value.get("seq").and_then(Value::as_u64)
}

/// 握手集合的硬依赖闭合与 planned 排除；这里是前端契约在本适配器的副本
fn assert_capability_set(capabilities: &[Value]) {
    let has = |id: &str| capabilities.iter().any(|value| value.as_str() == Some(id));
    for (child, parent) in [
        ("prompt.attachments", "prompt.send"),
        ("prompt.delivery", "prompt.send"),
        ("sessions.switch_running", "sessions.park"),
        ("sessions.fork", "sessions.park"),
        ("sessions.interrupt_keep_queue", "sessions.interrupt"),
        ("sessions.rewind", "sessions.replay"),
        ("models.switch", "models.list"),
        ("models.effort", "models.list"),
        ("agents.switch", "agents.list"),
        ("commands.list", "commands.invoke"),
        ("status.cost", "status.fields"),
    ] {
        assert!(
            !has(child) || has(parent),
            "{child} declared without hard prerequisite {parent}"
        );
    }
    for planned in ["sessions.export", "files.shared"] {
        assert!(
            !has(planned),
            "planned capability {planned} must not be declared"
        );
    }
}

#[test]
fn handshake_publishes_base_capabilities() {
    let mut client = Client::spawn("serve-idle.jsonl");
    let result = client.initialize();
    assert_eq!(result["protocol"]["major"], 2);
    assert_eq!(result["adapter"]["id"], "acp");
    let capabilities = result["capabilities"].as_array().expect("capabilities");
    for expected in [
        "chat.stream",
        "chat.reasoning",
        "prompt.send",
        "prompt.attachments",
        "prompt.delivery",
        "chat.tools",
        "chat.diff",
        "tasks.todos",
        "commands.invoke",
        "commands.list",
        "interaction.approvals",
        "interaction.questions",
        "interaction.suspend",
        "chat.images",
        "events.timestamp",
        "sessions.create",
        "sessions.park",
        "sessions.switch_running",
        "sessions.replay",
        "sessions.interrupt",
        "sessions.interrupt_keep_queue",
        "sessions.title",
        "sessions.delete",
    ] {
        assert!(
            capabilities.iter().any(|id| id.as_str() == Some(expected)),
            "missing {expected}"
        );
    }
    // serve-idle 没有声明 sessionCapabilities.list，默认 acp 模式就不该宣告
    assert!(
        capabilities
            .iter()
            .all(|id| id.as_str() != Some("sessions.list")),
        "sessions.list must follow the agent capability"
    );
    // 普通用例关了启动探测：目录类能力要等首个会话报告 modes/configOptions 后才升级
    for absent in [
        "models.list",
        "models.switch",
        "agents.list",
        "agents.switch",
        "models.effort",
        "status.fields",
        "status.cost",
    ] {
        assert!(
            capabilities.iter().all(|id| id.as_str() != Some(absent)),
            "unexpected {absent}"
        );
    }
    assert_capability_set(capabilities);
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn prompt_attachments_require_the_agent_image_capability() {
    let mut client = Client::spawn("serve-no-images.jsonl");
    let init = client.initialize();
    let capabilities = init["capabilities"].as_array().expect("capabilities");
    assert!(
        capabilities
            .iter()
            .all(|id| id.as_str() != Some("prompt.attachments")),
        "an agent without promptCapabilities.image must not offer attachments"
    );
    assert!(
        capabilities
            .iter()
            .any(|id| id.as_str() == Some("prompt.send")),
        "text prompts still work"
    );
    assert_capability_set(capabilities);
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn create_prompt_and_attach() {
    let mut client = Client::spawn("serve-basic.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    assert_eq!(session, "s-1");
    assert_eq!(created["session"]["status"], "idle");
    let created_event = client.wait_kind("session_created");
    assert_eq!(event_seq(&created_event), Some(1));
    assert_eq!(created_event["meta"]["id"], "s-1");

    let started = Instant::now();
    let prompt = client.prompt("p1", &session, "hello world");
    assert_eq!(prompt["turn"], "t-1");
    assert!(started.elapsed() < Duration::from_secs(2));

    let events = client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    let kinds: Vec<&str> = events
        .iter()
        .map(|event| event["kind"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        kinds,
        [
            "session_updated",
            "turn_started",
            "user_message",
            "content_delta",
            "content_delta",
            "session_updated",
            "turn_completed",
        ]
    );
    assert_eq!(events[0]["meta"]["status"], "working");
    assert_eq!(events[0]["meta"]["title"], "hello world");
    assert_eq!(events[3]["block"]["kind"], "thinking");
    assert_eq!(events[3]["block"]["text"], "thinking");
    assert_eq!(events[4]["block"]["kind"], "text");
    assert_eq!(events[4]["block"]["text"], "hello");
    let seqs: Vec<u64> = events.iter().filter_map(seq_of).collect();
    assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]));

    let history = client
        .call(
            "a1",
            "session.attach",
            json!({ "session": session, "limit": 100 }),
        )
        .expect("attach");
    assert_eq!(history["session"]["id"], "s-1");
    assert_eq!(history["events"].as_array().unwrap().len(), 8);
    assert!(history["next_cursor"].is_null());
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn prompt_attachments_become_image_blocks_and_echo_back() {
    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    let mut client = Client::spawn("serve-attachments.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    client.wait_kind("session_created");

    let bytes = STANDARD.decode(PIXEL).expect("decode pixel");
    let sha256 = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(
        client
            .call(
                "b1",
                "blob.put",
                json!({
                    "session": session,
                    "blob": "up-1",
                    "mime": "image/png",
                    "size": bytes.len(),
                    "sha256": sha256,
                    "offset": 0,
                    "bytes_b64": PIXEL,
                }),
            )
            .expect("blob.put"),
        json!({})
    );
    let chunk = client
        .call(
            "b2",
            "blob.get",
            json!({ "session": session, "blob": "up-1", "offset": 0, "max_bytes": 1024 }),
        )
        .expect("blob.get");
    assert_eq!(chunk["bytes_b64"], PIXEL);

    let reference = json!({
        "id": "up-1",
        "mime": "image/png",
        "size": bytes.len(),
        "sha256": sha256,
    });
    let prompt = client
        .call(
            "p1",
            "prompt",
            json!({
                "session": session,
                "text": "看图",
                "delivery": "steer",
                "attachments": [reference],
            }),
        )
        .expect("prompt");
    assert!(prompt["turn"].as_str().is_some());

    let events = client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    let user = events
        .iter()
        .find(|event| event["kind"].as_str() == Some("user_message"))
        .expect("user_message");
    assert_eq!(user["text"], "看图");
    assert_eq!(user["attachments"], json!([reference]));

    // 没上传过附件：整条提示被拒，不落到 agent
    let missing = client.call(
        "p2",
        "prompt",
        json!({
            "session": session,
            "text": "看图",
            "delivery": "steer",
            "attachments": [{
                "id": "up-x",
                "mime": "image/png",
                "size": bytes.len(),
                "sha256": sha256,
            }],
        }),
    );
    let error = missing.expect_err("missing attachment must be refused");
    assert_eq!(error["code"], -32000, "{error}");
    assert!(
        error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("was not uploaded"),
        "{error}"
    );
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn attach_pages_with_cursor() {
    let mut client = Client::spawn("serve-basic.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    client.prompt("p1", &session, "page me");
    client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );

    let first = client
        .call(
            "a1",
            "session.attach",
            json!({ "session": session, "limit": 2 }),
        )
        .expect("attach first");
    let events = first["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["seq"], 1);
    assert_eq!(first["next_cursor"], "2");

    let rest = client
        .call(
            "a2",
            "session.attach",
            json!({ "session": session, "cursor": first["next_cursor"], "limit": 500 }),
        )
        .expect("attach rest");
    let events = rest["events"].as_array().unwrap();
    assert!(events.iter().all(|event| event["seq"].as_u64() > Some(2)));
    assert!(rest["next_cursor"].is_null());

    let bad = client
        .call(
            "a3",
            "session.attach",
            json!({ "session": session, "limit": 0 }),
        )
        .unwrap_err();
    assert_eq!(bad["code"], -32602);
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn permission_round_trip() {
    let mut client = Client::spawn("serve-permission.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    client.prompt("p1", &session, "run");

    let request = client.wait_kind("request");
    let ui = &request["request"];
    assert_eq!(ui["kind"], "approval");
    assert_eq!(ui["title"], "Run tests");
    let options = ui["options"].as_array().unwrap();
    assert_eq!(options.len(), 2);
    assert_eq!(options[0]["id"], "allow");
    assert_eq!(options[1]["destructive"], true);
    let request_id = ui["id"].as_str().unwrap().to_owned();

    client
        .call(
            "u1",
            "ui.response",
            json!({ "session": session, "request": request_id, "value": "allow" }),
        )
        .expect("ui.response");
    let resolved = client.wait_kind("request_resolved");
    assert_eq!(resolved["value"], "allow");
    client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn dismissing_a_permission_cancels_the_agent_request() {
    let mut client = Client::spawn("serve-permission.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    client.prompt("p1", &session, "run");

    let request = client.wait_kind("request");
    let request_id = request["request"]["id"].as_str().unwrap().to_owned();

    client
        .call(
            "d1",
            "ui.dismiss",
            json!({ "session": session, "request": request_id.clone() }),
        )
        .expect("ui.dismiss");
    let cancelled = client.wait_kind("request_cancelled");
    assert_eq!(cancelled["request"], request_id);
    assert_eq!(cancelled["reason"], "dismissed");
    client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn interrupt_stops_the_turn() {
    let mut client = Client::spawn("serve-cancel.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    client.prompt("p1", &session, "never finishes");
    client.wait_kind("turn_started");

    client
        .call("x1", "session.interrupt", json!({ "session": session }))
        .expect("interrupt");
    let failed = client.wait_kind("turn_failed");
    assert_eq!(failed["error"]["code"], "cancelled");
    let idle = client.wait_event(|event| {
        event["kind"].as_str() == Some("session_updated")
            && event["meta"]["status"].as_str() == Some("idle")
    });
    assert_eq!(idle["meta"]["id"], "s-1");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn interrupt_keeps_queued_turns_when_asked() {
    let mut client = Client::spawn("serve-interrupt-keep.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    client.prompt("p1", &session, "never finishes");
    client.wait_kind("turn_started");
    // 等 agent 真的收到首个提示：否则本地方案可能在 ACP 调用发出前就收尾，
    // 排队提示会卡在 fake agent 仍未消费的那一步
    client.wait_kind("content_delta");

    let queued = client
        .call(
            "p2",
            "prompt",
            json!({ "session": session, "text": "after", "delivery": "follow_up" }),
        )
        .expect("queue follow-up");
    let queued_turn = queued["turn"].as_str().unwrap().to_owned();

    client
        .call(
            "x1",
            "session.interrupt",
            json!({ "session": session, "keep_queue": true }),
        )
        .expect("interrupt");
    let failed = client.wait_event(|event| {
        event["kind"].as_str() == Some("turn_failed")
            && event["error"]["code"].as_str() == Some("cancelled")
    });
    assert_eq!(failed["turn"], "t-1");
    client.wait_event(|event| {
        event["kind"].as_str() == Some("turn_started")
            && event["turn"].as_str() == Some(&queued_turn)
    });
    client.wait_event(|event| {
        event["kind"].as_str() == Some("turn_completed")
            && event["turn"].as_str() == Some(&queued_turn)
    });
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn interrupt_falls_back_when_agent_ignores_it() {
    let mut client = Client::spawn("serve-cancel-ignore.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    client.prompt("p1", &session, "stuck");
    client.wait_kind("turn_started");

    client
        .call("x1", "session.interrupt", json!({ "session": session }))
        .expect("interrupt");
    let failed = client.wait_event(|event| {
        event["kind"].as_str() == Some("turn_failed")
            && event["error"]["code"].as_str() == Some("cancelled")
    });
    assert_eq!(failed["turn"], "t-1");
    let error = client
        .call(
            "p2",
            "prompt",
            json!({ "session": session, "text": "after", "delivery": "follow_up" }),
        )
        .expect_err("prompt must be rejected while the cancelled turn is still in flight");
    assert_eq!(error["code"], -32000);
    assert_eq!(error["data"]["error"]["code"], "cancelled");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn interrupt_falls_back_and_discards_queued_turn() {
    let mut client = Client::spawn("serve-cancel-ignore.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    client.prompt("p1", &session, "stuck");
    client.wait_kind("turn_started");

    let interrupted = client
        .call(
            "p2",
            "prompt",
            json!({ "session": session, "text": "interrupt", "delivery": "interrupt" }),
        )
        .expect("interrupt");
    assert_eq!(interrupted["turn"], "t-2");

    let active_failed = client.wait_event(|event| {
        event["kind"].as_str() == Some("turn_failed") && event["turn"].as_str() == Some("t-1")
    });
    assert_eq!(active_failed["error"]["code"], "cancelled");
    let queued_failed = client.wait_event(|event| {
        event["kind"].as_str() == Some("turn_failed") && event["turn"].as_str() == Some("t-2")
    });
    assert_eq!(queued_failed["error"]["message"], "queued turn discarded");

    let error = client
        .call(
            "p3",
            "prompt",
            json!({ "session": session, "text": "after", "delivery": "follow_up" }),
        )
        .expect_err("prompt must be rejected while the cancelled turn is still in flight");
    assert_eq!(error["code"], -32000);
    assert_eq!(error["data"]["error"]["code"], "cancelled");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn interrupted_session_can_prompt_again() {
    let mut client = Client::spawn("serve-stop-prompt.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();

    client
        .call("s1", "session.interrupt", json!({ "session": session }))
        .expect("interrupt");

    client.prompt("p1", &session, "resume after interrupt");
    let completed = client.wait_kind("turn_completed");
    assert_eq!(completed["turn"], "t-1");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn session_lifecycle_and_list() {
    let mut client = Client::spawn_extra("serve-two.jsonl", &["--session-list", "local"]);
    client.initialize();
    let first = client.create("c1");
    let second = client.create("c2");
    assert_eq!(first["session"]["id"], "s-1");
    assert_eq!(second["session"]["id"], "s-2");
    client.wait_kind("session_created");

    let list = client
        .call("l1", "session.list", json!({}))
        .expect("session.list");
    assert_eq!(list["sessions"].as_array().unwrap().len(), 2);

    client
        .call(
            "r1",
            "session.rename",
            json!({ "session": "s-1", "title": "renamed" }),
        )
        .expect("rename");
    let renamed = client.wait_event(|event| {
        event["kind"].as_str() == Some("session_updated")
            && event["meta"]["title"].as_str() == Some("renamed")
    });
    assert_eq!(renamed["meta"]["id"], "s-1");

    client
        .call("s1", "session.interrupt", json!({ "session": "s-1" }))
        .expect("interrupt");

    client
        .call("d1", "session.delete", json!({ "session": "s-2" }))
        .expect("delete");
    let removed = client.wait_kind("session_removed");
    assert_eq!(removed["session"], "s-2");

    let list = client
        .call("l2", "session.list", json!({}))
        .expect("session.list again");
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], "s-1");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn acp_list_reads_the_agent_and_adopts_unknown_sessions() {
    // 默认模式就是 acp：列表必须真的问 agent
    let mut client = Client::spawn("serve-list-acp.jsonl");
    client.initialize();
    let created = client.create("c1");
    assert_eq!(created["session"]["id"], "s-1");

    let list = client
        .call("l1", "session.list", json!({}))
        .expect("session.list");
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2, "agent 翻完两页，本地建过的不重复出现");
    // 本进程建过的会话沿用原 id，标题以本地为准
    assert_eq!(sessions[0]["id"], "s-1");
    assert_eq!(sessions[0]["title"], "Session 1");
    // 陌生会话直接用 agent 的 sessionId
    assert_eq!(sessions[1]["id"], "a-2");
    assert_eq!(sessions[1]["title"], "from agent");
    assert_eq!(sessions[1]["status"], "idle");
    assert_eq!(sessions[1]["cwd"], "/tmp");
    assert!(sessions[1]["updated_at_ms"].as_u64().unwrap() > 0);
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn session_list_without_cwd_still_follows_the_cursor() {
    // doubao 把 cwd 当 scope：带 cwd 的请求发不了游标，第二页起直接 -32603。
    // 关掉 cwd 后两页都要翻到；夹具按 paramsExact 断言翻页请求里只剩 cursor
    let mut client =
        Client::spawn_extra("serve-list-no-cwd.jsonl", &["--session-list-cwd", "false"]);
    client.initialize();
    client.create("c1");

    let list = client
        .call("l1", "session.list", json!({}))
        .expect("session.list without cwd");
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2, "两页都要翻到");
    assert_eq!(sessions[0]["id"], "s-1");
    assert_eq!(sessions[1]["id"], "a-2");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn acp_list_hides_sessions_the_agent_cannot_restore() {
    // 只声明 list、没有 load/resume：陌生会话点开必失败，桥不把它列出来
    let mut client = Client::spawn("serve-list-no-restore.jsonl");
    client.initialize();
    client.create("c1");

    let list = client
        .call("l1", "session.list", json!({}))
        .expect("session.list");
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1, "本地建过的会话不受能力过滤");
    assert_eq!(sessions[0]["id"], "s-1");

    let error = client
        .call("a1", "session.attach", json!({ "session": "a-2" }))
        .expect_err("hidden session is not registered");
    assert_eq!(error["message"], "unknown session `a-2`");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn restore_off_hides_sessions_even_when_the_agent_can_load() {
    let mut client = Client::spawn_extra("serve-list-acp.jsonl", &["--session-restore", "off"]);
    client.initialize();
    client.create("c1");

    let list = client
        .call("l1", "session.list", json!({}))
        .expect("session.list");
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1, "restore 关掉后只列本进程建过的会话");
    assert_eq!(sessions[0]["id"], "s-1");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn resume_restores_the_session_without_history() {
    // agent 只声明 resume：点开先恢复上下文，历史仍然看不到
    let mut client = Client::spawn("serve-restore-resume.jsonl");
    client.initialize();
    client.create("c1");

    let list = client
        .call("l1", "session.list", json!({}))
        .expect("session.list");
    assert_eq!(list["sessions"].as_array().unwrap().len(), 2);

    let history = client
        .call("a1", "session.attach", json!({ "session": "a-2" }))
        .expect("attach restores the session");
    assert_eq!(history["events"].as_array().unwrap().len(), 0);
    let notice = client.wait_event(|event| {
        event["kind"].as_str() == Some("notice") && event["code"] == "history.unavailable"
    });
    assert_eq!(notice["code"], "history.unavailable");

    // 已经恢复过：再 attach 不再问 agent（夹具只有一次 resume），历史里也只有那条提示
    let again = client
        .call("a2", "session.attach", json!({ "session": "a-2" }))
        .expect("second attach");
    let events = again["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .all(|entry| entry["event"]["kind"] == "notice"),
        "resume 不产生对话内容: {events:?}"
    );

    // 恢复后能接着聊
    client.prompt("p1", "a-2", "carry on");
    let completed = client.wait_kind("turn_completed");
    assert_eq!(completed["kind"], "turn_completed");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn resume_failure_keeps_the_session_retryable() {
    let mut client = Client::spawn("serve-restore-resume-error.jsonl");
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    let error = client
        .call("a1", "session.attach", json!({ "session": "a-2" }))
        .expect_err("resume failed");
    assert_eq!(error["message"], "resume exploded");

    let history = client
        .call("a2", "session.attach", json!({ "session": "a-2" }))
        .expect("retry succeeds");
    assert_eq!(history["events"].as_array().unwrap().len(), 0);
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn prompt_while_loading_waits_for_the_restore() {
    let mut client = Client::spawn("serve-restore-resume-slow.jsonl");
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    client.send("a1", "session.attach", json!({ "session": "a-2" }));
    let accepted = client.prompt("p1", "a-2", "carry on");
    let turn = accepted["turn"].as_str().unwrap().to_owned();

    // 载入完成后排队回合才开跑
    let started = client.wait_event(|event| event["kind"].as_str() == Some("turn_started"));
    assert_eq!(started["turn"].as_str(), Some(turn.as_str()));
    let completed = client.wait_kind("turn_completed");
    assert_eq!(completed["turn"].as_str(), Some(turn.as_str()));

    let attach = client
        .take_match(TIMEOUT, |value| {
            (value["id"].as_str() == Some("a1")).then(|| value.clone())
        })
        .expect("attach reply");
    assert_eq!(attach["result"]["events"].as_array().unwrap().len(), 0);
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn load_replays_history_as_turns() {
    // agent 声明 loadSession：attach 时把整段历史拉回来，按回合合成
    let mut client = Client::spawn("serve-restore-load.jsonl");
    client.initialize();
    client.create("c1");

    let list = client
        .call("l1", "session.list", json!({}))
        .expect("session.list");
    assert_eq!(list["sessions"].as_array().unwrap().len(), 2);

    let history = client
        .call("a1", "session.attach", json!({ "session": "a-2" }))
        .expect("attach replays history");
    // load 应答里的目录要落进会话
    assert_eq!(history["session"]["model"], "flash");
    assert_eq!(history["session"]["agent"], "code");

    let events: Vec<&Value> = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry["event"])
        .collect();
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|event| event["kind"].as_str())
        .collect();

    assert_eq!(kinds.first().copied(), Some("turn_started"));
    let users: Vec<&str> = events
        .iter()
        .filter(|event| event["kind"] == "user_message")
        .filter_map(|event| event["text"].as_str())
        .collect();
    assert_eq!(users, vec!["first question", "second question"]);

    let blocks: Vec<&str> = events
        .iter()
        .filter(|event| event["kind"] == "content_delta")
        .filter_map(|event| event["block"]["kind"].as_str())
        .collect();
    assert!(blocks.contains(&"thinking"), "{blocks:?}");
    assert!(blocks.contains(&"tool_call"), "{blocks:?}");
    assert!(blocks.contains(&"diff"), "{blocks:?}");
    // 用户消息必须排在它所在回合的内容之前
    let mut user_seen = false;
    for event in &events {
        match event["kind"].as_str() {
            Some("turn_started") => user_seen = false,
            Some("user_message") => user_seen = true,
            Some("content_delta") => assert!(user_seen, "正文排在同回合用户消息之前: {event}"),
            _ => {}
        }
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "turn_completed")
            .count(),
        2,
        "两条用户消息就是两个历史回合"
    );

    let todos = events
        .iter()
        .find(|event| event["kind"] == "todos")
        .expect("plan 落成待办");
    assert_eq!(todos["todos"].as_array().unwrap().len(), 2);
    // usage 不属于历史
    assert!(
        !events.iter().any(|event| event["kind"] == "status_fields"),
        "回放里的 usage 不该进历史"
    );

    // 已载入：再 attach 不再 load（夹具只有一个 load 步骤）
    let again = client
        .call("a2", "session.attach", json!({ "session": "a-2" }))
        .expect("second attach");
    assert_eq!(again["events"].as_array().unwrap().len(), events.len());
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn load_replays_text_only_turns_in_order() {
    // 没有思考与工具的历史也要按用户消息分段，正文不能先于问句落进同一个回合
    let mut client = Client::spawn("serve-restore-load-text.jsonl");
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    let history = client
        .call("a1", "session.attach", json!({ "session": "a-2" }))
        .expect("attach");
    let events: Vec<&Value> = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry["event"])
        .collect();
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|event| event["kind"].as_str())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "turn_started",
            "user_message",
            "content_delta",
            "turn_completed",
            "turn_started",
            "user_message",
            "content_delta",
            "turn_completed",
        ],
        "纯文本历史按用户消息分成两个回合"
    );
    let texts: Vec<&str> = events
        .iter()
        .filter(|event| event["kind"] == "content_delta")
        .filter_map(|event| event["block"]["text"].as_str())
        .collect();
    assert_eq!(texts, vec!["first answer", "second answer"]);
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn load_history_without_user_message_starts_a_turn() {
    let mut client = Client::spawn("serve-restore-load-agent-first.jsonl");
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    let history = client
        .call("a1", "session.attach", json!({ "session": "a-2" }))
        .expect("attach");
    let events = history["events"].as_array().unwrap();
    let first = &events[0]["event"];
    assert_eq!(first["kind"], "turn_started");
    assert_eq!(events[1]["event"]["kind"], "content_delta");
    assert_eq!(events[1]["event"]["block"]["text"], "straight answer");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn load_failure_clears_history_and_can_retry() {
    let mut client = Client::spawn("serve-restore-load-error.jsonl");
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    let error = client
        .call("a1", "session.attach", json!({ "session": "a-2" }))
        .expect_err("load failed");
    assert_eq!(error["message"], "load exploded");

    let history = client
        .call("a2", "session.attach", json!({ "session": "a-2" }))
        .expect("retry replays again");
    let events = history["events"].as_array().unwrap();
    assert_eq!(events[0]["seq"], 1, "失败后回放与序号都从零开始");
    assert_eq!(events[1]["event"]["text"], "retried question");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn load_history_respects_the_replay_cap() {
    let mut client = Client::spawn_extra(
        "serve-restore-load-chunks.jsonl",
        &["--replay-max-events", "3"],
    );
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    let history = client
        .call("a1", "session.attach", json!({ "session": "a-2" }))
        .expect("attach");
    assert!(history["events"].as_array().unwrap().len() <= 3);
    let notice = client.wait_event(|event| {
        event["kind"].as_str() == Some("notice") && event["code"] == "replay.truncated"
    });
    assert_eq!(notice["code"], "replay.truncated");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn load_timeout_reports_an_error() {
    let mut client = Client::spawn_extra(
        "serve-restore-load-hang.jsonl",
        &["--load-timeout-ms", "300"],
    );
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    let error = client
        .call("a1", "session.attach", json!({ "session": "a-2" }))
        .expect_err("load timed out");
    assert!(
        error["message"].as_str().unwrap().contains("timed out"),
        "{error}"
    );
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn slow_load_suspends_the_frontend_until_the_history_is_ready() {
    let mut client = Client::spawn("serve-restore-load-suspends.jsonl");
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    client.send("a1", "session.attach", json!({ "session": "a-2" }));
    let suspend = client.wait_event(|event| event["kind"].as_str() == Some("suspend"));
    assert_eq!(suspend["id"], "restore:a-2");
    assert!(
        suspend["text"].as_str().unwrap().contains("恢复会话历史"),
        "{suspend}"
    );
    assert!(suspend.get("seq").is_none(), "挂起是全局事件");
    // 挂起必须早于应答：前端先被按住，历史到了才放开
    assert!(
        client
            .inbox
            .iter()
            .all(|value| value["id"].as_str() != Some("a1")),
        "attach reply should only come after the suspend"
    );

    let attach = client
        .take_match(TIMEOUT, |value| {
            (value["id"].as_str() == Some("a1")).then(|| value.clone())
        })
        .expect("attach reply");
    assert!(attach.get("error").is_none(), "{attach}");

    let resume = client.wait_kind("resume");
    assert_eq!(resume["id"], "restore:a-2");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn load_timeout_releases_the_suspend() {
    let mut client = Client::spawn_extra(
        "serve-restore-load-hang.jsonl",
        &["--load-timeout-ms", "1100"],
    );
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    client.send("a1", "session.attach", json!({ "session": "a-2" }));
    let suspend = client.wait_event(|event| event["kind"].as_str() == Some("suspend"));
    assert_eq!(suspend["id"], "restore:a-2");

    let error = client
        .take_match(TIMEOUT, |value| {
            (value["id"].as_str() == Some("a1")).then(|| value.clone())
        })
        .expect("attach error");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("timed out"),
        "{error}"
    );

    // 载入失败也要解除挂起：不能把前端按在框里等一个不会再来的回放
    let resume = client.wait_kind("resume");
    assert_eq!(resume["id"], "restore:a-2");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn delete_during_load_reports_unknown_to_the_waiter() {
    let mut client = Client::spawn("serve-restore-load-slow.jsonl");
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    client.send("a1", "session.attach", json!({ "session": "a-2" }));
    client
        .call("d1", "session.delete", json!({ "session": "a-2" }))
        .expect("delete");
    let removed = client.wait_kind("session_removed");
    assert_eq!(removed["session"], "a-2");

    let attach = client
        .take_match(TIMEOUT, |value| {
            (value["id"].as_str() == Some("a1")).then(|| value.clone())
        })
        .expect("attach reply");
    assert_eq!(attach["error"]["message"], "unknown session `a-2`");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn late_replay_after_a_failed_load_is_dropped() {
    // 载入超时后 agent 还在推历史：这些更新不能漏成实时事件
    let mut client = Client::spawn_extra(
        "serve-restore-load-late.jsonl",
        &["--load-timeout-ms", "300"],
    );
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    client
        .call("a1", "session.attach", json!({ "session": "a-2" }))
        .expect_err("load timed out");

    let stray = client.take_match(Duration::from_millis(1200), |value| {
        (value.get("method").and_then(Value::as_str) == Some("event")
            && value["params"]["event"]["kind"] == "todos")
            .then(|| value.clone())
    });
    assert!(stray.is_none(), "超时后的回放漏进了实时通道: {stray:?}");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn load_replays_images() {
    let mut client = Client::spawn("serve-restore-load-image.jsonl");
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    let history = client
        .call("a1", "session.attach", json!({ "session": "a-2" }))
        .expect("attach");
    let image = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry["event"])
        .find(|event| event["kind"] == "content_delta" && event["block"]["kind"] == "image")
        .expect("历史里的图片要落成块");
    assert!(!image["block"]["blob"]["id"].as_str().unwrap().is_empty());
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn prompt_to_an_unloaded_session_restores_it_first() {
    // 不经 attach 直接说话：先把历史要回来，回合排队到载入完成
    let mut client = Client::spawn("serve-restore-load-prompt.jsonl");
    client.initialize();
    client.create("c1");
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    let accepted = client.prompt("p1", "a-2", "carry on");
    let turn = accepted["turn"].as_str().unwrap().to_owned();
    let started = client.wait_event(|event| event["kind"].as_str() == Some("turn_started"));
    assert_eq!(started["turn"].as_str(), Some(turn.as_str()));
    let completed = client.wait_kind("turn_completed");
    assert_eq!(completed["turn"].as_str(), Some(turn.as_str()));
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn acp_list_errors_pass_through() {
    // agent 宣告了 list 但调用报错；桥不降级、不补本地表
    let mut client = Client::spawn("serve-list-error.jsonl");
    client.initialize();
    client.create("c1");

    let error = client
        .call("l1", "session.list", json!({}))
        .expect_err("agent fails session/list");
    assert_eq!(error["message"], "list exploded");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn unsupported_methods_and_bad_frames() {
    let mut client = Client::spawn("serve-idle.jsonl");
    client.initialize();

    let error = client.call("m1", "models.list", json!({})).unwrap_err();
    assert_eq!(error["code"], -32011);
    let error = client
        .call(
            "m2",
            "session.fork",
            json!({ "session": "s-1", "at": "t-1" }),
        )
        .unwrap_err();
    assert_eq!(error["code"], -32011);
    let error = client.call("m3", "nope.method", json!({})).unwrap_err();
    assert_eq!(error["code"], -32601);
    let error = client.call("m4", "prompt", json!({})).unwrap_err();
    assert_eq!(error["code"], -32602);

    client.send_raw("{oops");
    let frame = client
        .take_match(TIMEOUT, |value| value.get("error").map(|_| value.clone()))
        .expect("parse error frame");
    assert_eq!(frame["error"]["code"], -32700);
    assert!(frame["id"].is_null());
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn flow_pause_buffers_then_resumes() {
    let mut client = Client::spawn("serve-flow.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    client.wait_kind("session_created");

    client
        .call("f1", "flow.pause", json!({ "session": session }))
        .expect("pause");
    let prompt = client.prompt("p1", &session, "buffered");
    assert_eq!(prompt["turn"], "t-1");
    assert!(
        client.collect_events(Duration::from_millis(300)).is_empty(),
        "paused session must not emit live events"
    );

    client
        .call("f2", "flow.resume", json!({ "session": session }))
        .expect("resume");
    let events = client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    assert!(
        events.iter().any(|event| {
            event["kind"].as_str() == Some("content_delta")
                && event["block"]["text"].as_str() == Some("buffered")
        }),
        "events: {events:#?}"
    );
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn create_timeout_is_reported() {
    let mut client = Client::spawn_with("serve-timeout.jsonl", 100, 200);
    client.initialize();
    let cwd = client.cwd.clone();
    let error = client
        .call("c1", "session.create", json!({ "cwd": cwd }))
        .unwrap_err();
    assert_eq!(error["code"], -32000);
    assert!(
        error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("in time"),
        "unexpected error: {error}"
    );
    let _ = client.shutdown();
}

fn block_of<'a>(events: &'a [Value], kind: &str) -> &'a Value {
    events
        .iter()
        .find(|event| {
            event["kind"].as_str() == Some("content_delta")
                && event["block"]["kind"].as_str() == Some(kind)
        })
        .unwrap_or_else(|| panic!("no `{kind}` block in {events:?}"))
}

#[test]
fn tools_plan_usage_and_commands_reach_the_shell() {
    let mut client = Client::spawn("serve-s3-tools.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["session"]["model"], "flash");
    assert_eq!(created["session"]["agent"], "plan");
    assert!(
        created["session"].get("effort").is_none(),
        "default 档不写进会话元数据"
    );

    // 关了启动探测：目录能力在首个会话后升级
    let changed = client.wait_kind("capabilities_changed");
    let caps = changed["capabilities"].as_array().expect("capabilities");
    for expected in [
        "models.list",
        "models.switch",
        "agents.list",
        "agents.switch",
        "models.effort",
    ] {
        assert!(
            caps.iter().any(|id| id.as_str() == Some(expected)),
            "missing {expected}"
        );
    }
    assert_capability_set(caps);

    let models = client
        .call("m1", "models.list", json!({}))
        .expect("models.list");
    let models = models["models"].as_array().expect("models");
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["id"], "flash");
    assert!(models[0]["is_default"].as_bool().unwrap());
    assert_eq!(models[1]["efforts"], json!(["default", "high"]));
    let agents = client
        .call("a1", "agents.list", json!({}))
        .expect("agents.list");
    assert_eq!(agents["agents"].as_array().unwrap().len(), 2);

    client.prompt("p1", &session, "do it");
    let events = client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );

    let call = block_of(&events, "tool_call");
    assert_eq!(call["block"]["call_id"], "c1");
    assert_eq!(call["block"]["name"], "edit");
    assert_eq!(
        call["block"]["arguments"],
        json!({"path":"a.txt"}).to_string()
    );

    let diff = block_of(&events, "diff");
    assert_eq!(diff["block"]["path"], "/tmp/a.txt");
    let patch = diff["block"]["patch"].as_str().expect("patch");
    assert!(
        patch.contains("@@ -1,2 +1,2 @@"),
        "unexpected patch: {patch}"
    );
    assert!(patch.contains("-two\n+TWO\n"), "unexpected patch: {patch}");
    assert_eq!(diff["block"]["additions"], 1);
    assert_eq!(diff["block"]["deletions"], 1);
    assert_eq!(diff["block"]["call_id"], "c1");

    let result = block_of(&events, "tool_result");
    assert_eq!(result["block"]["output"], "ok");
    assert_eq!(result["block"]["is_error"], false);

    // 顺序：调用卡 → diff → 结果
    let position = |kind: &str| {
        events
            .iter()
            .position(|event| {
                event["kind"].as_str() == Some("content_delta")
                    && event["block"]["kind"].as_str() == Some(kind)
            })
            .expect(kind)
    };
    assert!(position("tool_call") < position("diff"));
    assert!(position("diff") < position("tool_result"));

    let todos = events
        .iter()
        .find(|event| event["kind"].as_str() == Some("todos"))
        .expect("todos");
    assert_eq!(todos["todos"][0]["content"], "Read a.txt");
    assert_eq!(todos["todos"][0]["status"], "completed");
    assert_eq!(todos["todos"][1]["status"], "in_progress");

    let status = events
        .iter()
        .find(|event| event["kind"].as_str() == Some("status_fields"))
        .expect("status fields");
    assert_eq!(status["fields"][0]["value"], "12.3k / 200k");
    assert_eq!(status["fields"][1]["value"], "0.0123 USD");
    let caps = events
        .iter()
        .find(|event| {
            event["kind"].as_str() == Some("capabilities_changed")
                && event["capabilities"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some("status.fields")))
        })
        .and_then(|event| event["capabilities"].as_array())
        .expect("usage upgrades capabilities");
    assert!(caps.iter().any(|id| id.as_str() == Some("status.cost")));
    assert_capability_set(caps);

    assert!(
        events.iter().any(|event| {
            event["kind"].as_str() == Some("session_updated")
                && event["meta"]["title"] == "Renamed by agent"
        }),
        "agent title update missing"
    );

    let commands = client
        .call("cmd1", "commands.list", json!({ "session": session }))
        .expect("commands.list");
    assert_eq!(commands["commands"][0]["name"], "compact");
    assert_eq!(commands["commands"][0]["args_hint"], "focus");

    assert_eq!(client.shutdown(), 0);
}

#[test]
fn elicitation_form_round_trip() {
    let mut client = Client::spawn("serve-s3-elicitation.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    client.prompt("p1", &session, "ask me");

    let request = client.wait_event(|event| {
        event["kind"].as_str() == Some("request") && event["request"]["kind"] == "form"
    });
    let form = &request["request"];
    assert_eq!(form["title"], "Input requested");
    assert_eq!(form["body"], "Please fill in");
    let fields = form["fields"].as_array().expect("fields");
    assert_eq!(fields.len(), 3);
    let name = fields.iter().find(|field| field["id"] == "name").unwrap();
    assert_eq!(name["kind"], "text");
    assert_eq!(name["required"], true);
    let confirm = fields
        .iter()
        .find(|field| field["id"] == "confirm")
        .unwrap();
    assert_eq!(confirm["kind"], "bool");
    assert_eq!(confirm["default"], true);

    let id = form["id"].as_str().unwrap().to_owned();
    client
        .call(
            "r1",
            "ui.response",
            json!({
                "session": session,
                "request": id,
                "value": { "name": "demo", "count": "3", "confirm": true },
            }),
        )
        .expect("ui.response");
    client.wait_event(|event| {
        event["kind"].as_str() == Some("request_resolved") && event["request"] == id
    });
    let events = client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    let text = block_of(&events, "text");
    assert_eq!(text["block"]["text"], "thanks");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn catalog_switches_and_command_invoke() {
    let mut client = Client::spawn("serve-s3-catalog.jsonl");
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();

    client.prompt("p1", &session, "hello");
    client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );

    let commands = client
        .call("cmd1", "commands.list", json!({ "session": session }))
        .expect("commands.list");
    assert_eq!(commands["commands"][0]["name"], "compact");

    let invoked = client
        .call(
            "invoke",
            "command.invoke",
            json!({ "session": session, "command": "compact", "args": ["now"] }),
        )
        .expect("command.invoke");
    assert!(
        invoked.get("output").is_none(),
        "unexpected output: {invoked}"
    );
    client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );

    client
        .call(
            "set-model",
            "model.set",
            json!({ "session": session, "model": "pro" }),
        )
        .expect("model.set");
    let updated = client.wait_kind("session_updated");
    assert_eq!(updated["meta"]["model"], "pro");

    client
        .call(
            "set-agent",
            "agent.set",
            json!({ "session": session, "agent": "edit" }),
        )
        .expect("agent.set");
    let updated = client.wait_kind("session_updated");
    assert_eq!(updated["meta"]["agent"], "edit");

    client
        .call(
            "set-effort",
            "effort.set",
            json!({ "session": session, "effort": "high" }),
        )
        .expect("effort.set");
    let updated = client.wait_kind("session_updated");
    assert_eq!(updated["meta"]["effort"], "high");

    assert_eq!(client.shutdown(), 0);
}

#[test]
fn create_applies_launchpad_choices() {
    let mut client = Client::spawn("serve-s3-create-override.jsonl");
    client.initialize();
    // 模型/agent/等级来自目录，必须先是已知能力
    client.create("c1");
    let cwd = client.cwd.clone();
    let created = client
        .call(
            "c2",
            "session.create",
            json!({ "cwd": cwd, "model": "pro", "agent": "edit", "effort": "high" }),
        )
        .expect("session.create");
    assert_eq!(created["session"]["id"], "s-2");
    assert_eq!(created["session"]["model"], "pro");
    assert_eq!(created["session"]["agent"], "edit");
    assert_eq!(created["session"]["effort"], "high");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn catalog_methods_are_unavailable_without_options() {
    let mut client = Client::spawn("serve-basic.jsonl");
    client.initialize();
    client.create("c1");
    for method in ["models.list", "agents.list"] {
        let error = client.call("x", method, json!({})).unwrap_err();
        assert_eq!(error["code"], -32011, "{method}: {error}");
    }
    let _ = client.shutdown();
}

fn block_text(event: &Value) -> Option<&str> {
    if event["kind"].as_str() != Some("content_delta") {
        return None;
    }
    event["block"]["text"].as_str()
}

const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

#[test]
fn concurrency_gate_serializes_across_sessions() {
    let mut client = Client::spawn_extra("serve-s4-gate.jsonl", &["--max-concurrent-turns", "1"]);
    let result = client.initialize();
    // 闸门限死一个回合时不宣告运行中切换
    assert!(
        result["capabilities"].as_array().is_some_and(|caps| caps
            .iter()
            .all(|id| id.as_str() != Some("sessions.switch_running"))),
        "sessions.switch_running must follow the concurrency gate"
    );
    let first = client.create("c1")["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    client.wait_kind("session_created");
    let second = client.create("c2")["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    client.wait_kind("session_created");

    client.prompt("p1", &first, "one");
    let events = client.collect_until(|event| block_text(event) == Some("first"), TIMEOUT);
    assert!(
        events
            .iter()
            .any(|event| block_text(event) == Some("first")),
        "first turn did not start: {events:?}"
    );

    client.prompt("p2", &second, "two");
    client.wait_event(|event| {
        event["kind"].as_str() == Some("turn_started")
            && event["session"].as_str() == Some(second.as_str())
    });
    let quiet = client.collect_events(Duration::from_millis(400));
    assert!(
        quiet
            .iter()
            .all(|event| block_text(event) != Some("second")),
        "second turn leaked past the gate: {quiet:?}"
    );

    client
        .call("x1", "session.interrupt", json!({ "session": first }))
        .expect("interrupt first");
    let events = client.collect_until(
        |event| {
            event["kind"].as_str() == Some("turn_completed")
                && event["session"].as_str() == Some(second.as_str())
        },
        TIMEOUT,
    );
    assert!(
        events
            .iter()
            .any(|event| block_text(event) == Some("second")),
        "second turn never ran after the slot freed: {events:?}"
    );
    let _ = client.shutdown();
}

#[test]
fn replay_is_capped_and_attach_reports_truncation() {
    let mut client = Client::spawn_extra("serve-s4-replay.jsonl", &["--replay-max-events", "3"]);
    client.initialize();
    let session = client.create("c1")["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    client.wait_kind("session_created");
    client.prompt("p1", &session, "many chunks");
    client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );

    let history = client
        .call(
            "a1",
            "session.attach",
            json!({ "session": session, "limit": 100 }),
        )
        .expect("attach");
    let events = history["events"].as_array().expect("events");
    assert_eq!(events.len(), 3, "replay cap not applied: {history:?}");
    assert!(history["next_cursor"].is_null());
    let first_seq = events[0]["seq"].as_u64().expect("seq");
    assert!(first_seq > 1, "the oldest events should be dropped");
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event["seq"].as_u64(), Some(first_seq + index as u64));
    }

    let notice = client.wait_event(|event| {
        event["kind"].as_str() == Some("notice")
            && event["code"].as_str() == Some("replay.truncated")
    });
    let expected_first = first_seq.to_string();
    assert_eq!(
        notice["params"]["first_seq"].as_str(),
        Some(expected_first.as_str())
    );
    assert!(
        notice["params"]["dropped"]
            .as_str()
            .and_then(|value| value.parse::<u64>().ok())
            .is_some_and(|dropped| dropped > 0)
    );
    let _ = client.shutdown();
}

#[test]
fn title_sync_uses_the_agent_capability() {
    let mut client = Client::spawn("serve-s4-title.jsonl");
    client.initialize();
    let session = client.create("c1")["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    client.wait_kind("session_created");

    client
        .call(
            "r1",
            "session.rename",
            json!({ "session": session, "title": "Renamed" }),
        )
        .expect("rename");
    let updated = client.wait_event(|event| {
        event["kind"].as_str() == Some("session_updated")
            && event["meta"]["title"].as_str() == Some("Renamed (stored)")
    });
    assert_eq!(updated["meta"]["title"], "Renamed (stored)");
    let _ = client.shutdown();
}

#[test]
fn probe_authenticates_before_exiting() {
    let output = Command::new(env!("CARGO_BIN_EXE_acp2rsjp"))
        .args([
            "--agent",
            env!("CARGO_BIN_EXE_fake-acp-agent"),
            "--auth-method",
            "oauth",
            "--probe",
            "--",
            &fixture("serve-s4-auth.jsonl"),
        ])
        .output()
        .expect("run probe");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("authenticated: oauth"), "{stdout}");
    assert!(stdout.contains("protocol: 1"), "{stdout}");
}

#[test]
fn images_are_stored_and_served_in_chunks() {
    let mut client = Client::spawn("serve-s4-image.jsonl");
    let init = client.initialize();
    assert!(
        init["capabilities"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some("chat.images")))
    );
    let session = client.create("c1")["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    client.wait_kind("session_created");
    client.prompt("p1", &session, "screenshot");
    let events = client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    let images: Vec<&Value> = events
        .iter()
        .filter(|event| {
            event["kind"].as_str() == Some("content_delta")
                && event["block"]["kind"].as_str() == Some("image")
        })
        .collect();
    assert_eq!(images.len(), 2, "standalone and tool image: {events:?}");

    let standalone = images
        .iter()
        .find(|event| event["block"]["call_id"].is_null())
        .expect("standalone image");
    let blob = &standalone["block"]["blob"];
    assert_eq!(blob["mime"].as_str(), Some("image/png"));
    assert_eq!(blob["size"].as_u64(), Some(70));
    assert_eq!(blob["name"].as_str(), Some("shot.png"));
    let id = blob["id"].as_str().expect("blob id").to_owned();

    let tool_image = images
        .iter()
        .find(|event| event["block"]["call_id"].as_str() == Some("c1"))
        .expect("tool image");
    assert_eq!(
        tool_image["block"]["blob"]["id"].as_str(),
        Some(id.as_str())
    );

    let mut bytes = Vec::new();
    let mut offset = 0;
    loop {
        let result = client
            .call(
                &format!("b{offset}"),
                "blob.get",
                json!({
                    "session": session,
                    "blob": id,
                    "offset": offset,
                    "max_bytes": 16
                }),
            )
            .expect("blob.get");
        let chunk = STANDARD
            .decode(result["bytes_b64"].as_str().expect("base64"))
            .expect("valid base64");
        bytes.extend_from_slice(&chunk);
        match result["next_offset"].as_u64() {
            Some(next) => offset = next,
            None => break,
        }
    }
    let expected = STANDARD.decode(PIXEL).expect("fixture png");
    assert_eq!(bytes, expected);
    let digest = Sha256::digest(&bytes);
    let hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(blob["sha256"].as_str(), Some(hex.as_str()));
    let _ = client.shutdown();
}

#[test]
fn disabled_capabilities_are_not_declared() {
    let mut client = Client::spawn_extra(
        "serve-idle.jsonl",
        &[
            "--disable-capability",
            "chat.tools",
            "--disable-capability",
            "chat.images",
        ],
    );
    let init = client.initialize();
    let capabilities = init["capabilities"].as_array().expect("capabilities");
    assert!(
        capabilities
            .iter()
            .any(|id| id.as_str() == Some("chat.stream"))
    );
    assert!(
        capabilities
            .iter()
            .all(|id| id.as_str() != Some("chat.tools"))
    );
    assert!(
        capabilities
            .iter()
            .all(|id| id.as_str() != Some("chat.images"))
    );
    let _ = client.shutdown();
}

#[test]
fn disable_prefix_removes_the_whole_group() {
    let mut client =
        Client::spawn_extra("serve-s3-tools.jsonl", &["--disable-capability", "models"]);
    let init = client.initialize();
    let capabilities = init["capabilities"].as_array().expect("capabilities");
    assert!(
        capabilities
            .iter()
            .all(|id| !id.as_str().unwrap_or_default().starts_with("models."))
    );

    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    let changed = client.wait_kind("capabilities_changed");
    let caps = changed["capabilities"].as_array().expect("capabilities");
    assert!(
        caps.iter()
            .all(|id| !id.as_str().unwrap_or_default().starts_with("models.")),
        "models.* must stay disabled after the catalog upgrade"
    );
    assert!(caps.iter().any(|id| id.as_str() == Some("agents.list")));
    assert_capability_set(caps);

    let error = client.call("m1", "models.list", json!({})).unwrap_err();
    assert_eq!(error["code"], -32011, "{error}");
    let error = client
        .call(
            "m2",
            "model.set",
            json!({ "session": session, "model": "pro" }),
        )
        .unwrap_err();
    assert_eq!(error["code"], -32011, "{error}");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn disabled_parent_blocks_dependent_methods() {
    let mut client = Client::spawn_extra(
        "serve-s3-tools.jsonl",
        &["--disable-capability", "commands.invoke"],
    );
    let init = client.initialize();
    let capabilities = init["capabilities"].as_array().expect("capabilities");
    assert!(
        capabilities
            .iter()
            .any(|id| id.as_str() == Some("commands.list")),
        "the child stays declared; the shell blocks it"
    );
    assert!(
        capabilities
            .iter()
            .all(|id| id.as_str() != Some("commands.invoke"))
    );

    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    let error = client
        .call("m1", "commands.list", json!({ "session": session }))
        .unwrap_err();
    assert_eq!(error["code"], -32011, "{error}");
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn disabled_replay_keeps_park_declared() {
    let mut client = Client::spawn_extra(
        "serve-idle.jsonl",
        &["--disable-capability", "sessions.replay"],
    );
    let init = client.initialize();
    let capabilities = init["capabilities"].as_array().expect("capabilities");
    assert!(
        capabilities
            .iter()
            .all(|id| id.as_str() != Some("sessions.replay"))
    );
    assert!(
        capabilities
            .iter()
            .any(|id| id.as_str() == Some("sessions.park")),
        "park is a soft dependency and degrades instead of disappearing"
    );
    assert_capability_set(capabilities);
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn disabled_status_group_suppresses_usage_fields() {
    let mut client =
        Client::spawn_extra("serve-s3-tools.jsonl", &["--disable-capability", "status"]);
    client.initialize();
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    client.prompt("p1", &session, "do it");
    let events = client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    assert!(
        events
            .iter()
            .all(|event| event["kind"].as_str() != Some("status_fields")),
        "status.* is disabled: no status fields may be emitted"
    );
    for event in &events {
        let Some(caps) = event["capabilities"].as_array() else {
            continue;
        };
        assert!(
            caps.iter()
                .all(|id| !id.as_str().unwrap_or_default().starts_with("status.")),
            "usage must not upgrade a disabled status group"
        );
    }
    assert_eq!(client.shutdown(), 0);
}

#[test]
fn profile_can_supply_the_agent_command() {
    let dir = std::env::temp_dir();
    let profile_path = dir.join(format!("acp2rsjp-profile-{}.toml", std::process::id()));
    let profile = format!(
        "[agent]\ncommand = {:?}\nargs = [{:?}]\ncwd = {:?}\n\n[limits]\nreplay_max_events = 50\n",
        env!("CARGO_BIN_EXE_fake-acp-agent"),
        fixture("serve-basic.jsonl"),
        dir.to_string_lossy()
    );
    std::fs::write(&profile_path, profile).expect("write profile");
    let args = vec![
        "--serve".to_owned(),
        "--no-catalog-probe".to_owned(),
        "--profile".to_owned(),
        profile_path.to_string_lossy().into_owned(),
        "--create-timeout-ms".to_owned(),
        "800".to_owned(),
        "--cancel-grace-ms".to_owned(),
        "500".to_owned(),
        "--shutdown-grace-ms".to_owned(),
        "200".to_owned(),
    ];
    let mut client = Client::launch(args, dir.clone());
    client.initialize();
    let session = client.create("c1")["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    client.wait_kind("session_created");
    client.prompt("p1", &session, "hi");
    let events = client.collect_until(|event| block_text(event) == Some("hello"), TIMEOUT);
    assert!(
        events
            .iter()
            .any(|event| block_text(event) == Some("hello")),
        "{events:?}"
    );
    let _ = client.shutdown();
    let _ = std::fs::remove_file(profile_path);
}

#[test]
fn auth_required_carries_method_hint() {
    let mut client = Client::spawn("serve-s4-auth-required.jsonl");
    client.initialize();
    let session = client.create("c1")["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    client.wait_kind("session_created");
    client.prompt("p1", &session, "hello");
    let failed = client.wait_event(|event| event["kind"].as_str() == Some("turn_failed"));
    assert_eq!(failed["error"]["code"], "auth");
    let message = failed["error"]["message"].as_str().expect("message");
    assert!(message.contains("oauth"), "{message}");
    assert!(message.contains("--auth-method"), "{message}");
    let _ = client.shutdown();
}

#[test]
fn logout_runs_after_handshake() {
    let output = Command::new(env!("CARGO_BIN_EXE_acp2rsjp"))
        .args([
            "--agent",
            env!("CARGO_BIN_EXE_fake-acp-agent"),
            "--logout",
            "--",
            &fixture("serve-s4-logout.jsonl"),
        ])
        .output()
        .expect("run logout");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("logged out"));
}

#[test]
fn disabled_reasoning_and_images_are_filtered() {
    let mut client = Client::spawn_extra(
        "serve-basic.jsonl",
        &["--disable-capability", "chat.reasoning"],
    );
    let init = client.initialize();
    assert!(
        !init["capabilities"]
            .as_array()
            .expect("caps")
            .iter()
            .any(|id| id.as_str() == Some("chat.reasoning"))
    );
    let session = client.create("c1")["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    client.wait_kind("session_created");
    client.prompt("p1", &session, "hi");
    let events = client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    assert!(
        events
            .iter()
            .all(|event| event["block"]["kind"].as_str() != Some("thinking")),
        "thinking leaked: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| block_text(event) == Some("hello"))
    );
    let _ = client.shutdown();

    let mut client = Client::spawn_extra(
        "serve-s4-image.jsonl",
        &[
            "--disable-capability",
            "chat.images",
            "--disable-capability",
            "prompt.attachments",
        ],
    );
    let init = client.initialize();
    assert!(
        !init["capabilities"]
            .as_array()
            .expect("caps")
            .iter()
            .any(|id| id.as_str() == Some("chat.images"))
    );
    let session = client.create("c1")["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    client.wait_kind("session_created");
    client.prompt("p1", &session, "screenshot");
    let events = client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    assert!(
        events
            .iter()
            .all(|event| { event["block"]["kind"].as_str() != Some("image") }),
        "image leaked: {events:?}"
    );
    let error = client
        .call(
            "b1",
            "blob.get",
            json!({ "session": session, "blob": "blob-1", "offset": 0, "max_bytes": 16 }),
        )
        .unwrap_err();
    assert_eq!(error["code"], -32011, "{error}");
    let _ = client.shutdown();
}

// ---- 会话级 MCP 注入：只在 session/new 这一瞬带下去 ----

fn has_capability(result: &Value, id: &str) -> bool {
    result["capabilities"]
        .as_array()
        .is_some_and(|capabilities| capabilities.iter().any(|value| value.as_str() == Some(id)))
}

#[test]
fn session_create_carries_the_mcp_set() {
    // 断言在夹具里：session/new 的 mcpServers 必须恰好是这一条，
    // 关闭的那条不该下发
    let mut client = Client::spawn("serve-inject.jsonl");
    let init = client.initialize();
    assert!(has_capability(&init, "mcp.session"));

    let cwd = client.cwd.clone();
    let created = client
        .call(
            "c1",
            "session.create",
            json!({
                "cwd": cwd,
                "mcp": [
                    {
                        "id": "probe",
                        "transport": "stdio",
                        "command": "node",
                        "args": ["/skills/probe.mjs"],
                        "env": {"TOKEN": "x"}
                    },
                    // ACP 没有"登记但不连接"：关闭的那条不下发
                    { "id": "off", "transport": "stdio", "command": "node", "enabled": false }
                ]
            }),
        )
        .expect("session.create with mcp");
    assert_eq!(created["session"]["id"], "s-1");
    client.shutdown();
}

#[test]
fn remote_servers_map_to_the_http_shape() {
    let mut client = Client::spawn("serve-inject-http.jsonl");
    assert!(has_capability(&client.initialize(), "mcp.session"));

    let cwd = client.cwd.clone();
    client
        .call(
            "c1",
            "session.create",
            json!({
                "cwd": cwd,
                "mcp": [{
                    "id": "docs",
                    "transport": "http",
                    "url": "https://docs.example/mcp",
                    "headers": {"Authorization": "Bearer x"}
                }]
            }),
        )
        .expect("session.create with a remote server");
    client.shutdown();
}

#[test]
fn unsupported_transports_are_skipped() {
    // 前端下发整份清单，agent 没声明的传输跳过；夹具里 session/new 的
    // mcpServers 只认 probe，sse 那条不该出现
    let mut client = Client::spawn("serve-inject.jsonl");
    client.initialize();
    let cwd = client.cwd.clone();

    let created = client
        .call(
            "c1",
            "session.create",
            json!({
                "cwd": cwd,
                "mcp": [
                    {
                        "id": "probe",
                        "transport": "stdio",
                        "command": "node",
                        "args": ["/skills/probe.mjs"],
                        "env": {"TOKEN": "x"}
                    },
                    {"id": "docs", "transport": "sse", "url": "https://x.example/mcp"}
                ]
            }),
        )
        .expect("sse 跳过，建会话照常");
    assert_eq!(created["session"]["id"], "s-1");
    client.shutdown();
}

#[test]
fn the_set_is_validated_before_reaching_the_agent() {
    let mut client = Client::spawn("serve-inject-reject.jsonl");
    client.initialize();
    let cwd = client.cwd.clone();

    // 重名
    let error = client
        .call(
            "c2",
            "session.create",
            json!({
                "cwd": cwd,
                "mcp": [
                    {"id": "probe", "transport": "stdio", "command": "node"},
                    {"id": "probe", "transport": "stdio", "command": "node"}
                ]
            }),
        )
        .expect_err("同名两条要拒");
    assert_eq!(error["code"], -32602);

    // stdio 没命令
    let error = client
        .call(
            "c3",
            "session.create",
            json!({"cwd": cwd, "mcp": [{"id": "probe", "transport": "stdio"}]}),
        )
        .expect_err("缺命令要拒");
    assert_eq!(error["code"], -32602);

    // 空 id
    let error = client
        .call(
            "c4",
            "session.create",
            json!({"cwd": cwd, "mcp": [{"id": "  ", "transport": "stdio", "command": "node"}]}),
        )
        .expect_err("空 id 要拒");
    assert_eq!(error["code"], -32602);

    client.shutdown();
}

#[test]
fn mcp_session_is_optional() {
    let mut client = Client::spawn_extra(
        "serve-inject-reject.jsonl",
        &["--disable-capability", "mcp.session"],
    );
    let init = client.initialize();
    assert!(!has_capability(&init, "mcp.session"));

    let cwd = client.cwd.clone();
    let error = client
        .call(
            "c1",
            "session.create",
            json!({"cwd": cwd, "mcp": [{"id": "probe", "transport": "stdio", "command": "node"}]}),
        )
        .expect_err("没声明 mcp.session 就不该收集合");
    assert_eq!(error["code"], -32011);
    client.shutdown();
}

#[test]
fn restore_carries_the_mcp_set() {
    // 从 agent 列表捡回来的会话没有本地集合，attach 带来的清单要落到 session/load；
    // 夹具里断言 mcpServers 恰好是这一条
    let mut client = Client::spawn("serve-restore-inject.jsonl");
    client.initialize();
    client
        .call("l1", "session.list", json!({}))
        .expect("session.list");

    let history = client
        .call(
            "a1",
            "session.attach",
            json!({
                "session": "a-2",
                "mcp": [{
                    "id": "probe",
                    "transport": "stdio",
                    "command": "node",
                    "args": ["/skills/probe.mjs"],
                    "env": {"TOKEN": "x"}
                }]
            }),
        )
        .expect("attach restores with mcp");
    assert_eq!(history["session"]["id"], "a-2");
    client.shutdown();
}

#[test]
fn probe_publishes_the_catalog_before_any_session() {
    let mut client = Client::spawn_probe("probe-initial.jsonl");
    let init = client.initialize();
    assert!(
        !has_capability(&init, "models.list"),
        "握手应答先于探测完成，目录能力随后由 capabilities_changed 补上"
    );

    let changed = client.wait_event(|event| {
        event["kind"].as_str() == Some("capabilities_changed")
            && event["capabilities"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some("models.list")))
    });
    let caps = changed["capabilities"].as_array().expect("capabilities");
    for expected in [
        "models.list",
        "models.switch",
        "agents.list",
        "agents.switch",
        "models.effort",
    ] {
        assert!(
            caps.iter().any(|id| id.as_str() == Some(expected)),
            "missing {expected}"
        );
    }
    assert_capability_set(caps);

    // 还没建任何会话，落地页要用的目录已经能问
    let models = client
        .call("m1", "models.list", json!({}))
        .expect("models.list");
    let models = models["models"].as_array().expect("models");
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["id"], "flash");
    assert!(models[0]["is_default"].as_bool().unwrap());
    assert_eq!(models[1]["id"], "pro");
    assert_eq!(models[1]["efforts"], json!(["default", "high"]));

    // 有 delete 能力的 agent：探测会话看完目录就删，真实会话另建
    let created = client.create("c1");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    assert_eq!(session, "s-1");
    client.wait_kind("session_created");
    client.prompt("p1", &session, "hi");
    let events = client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    assert!(
        events
            .iter()
            .any(|event| block_text(event) == Some("hello")),
        "{events:?}"
    );
    let _ = client.shutdown();
}

#[test]
fn probe_session_is_adopted_by_the_first_create() {
    let mut client = Client::spawn_probe("probe-adopt.jsonl");
    client.initialize();
    client.wait_event(|event| {
        event["kind"].as_str() == Some("capabilities_changed")
            && event["capabilities"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some("models.list")))
    });

    // 无 delete 能力：首个同目录建会话直接接手探测会话，不再发 session/new
    let cwd = client.cwd.clone();
    let created = client
        .call("c1", "session.create", json!({"cwd": cwd, "model": "pro"}))
        .expect("session.create");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    assert_eq!(session, "s-1");
    assert_eq!(created["session"]["model"], "pro");
    client.wait_kind("session_created");

    // 提示落在接手的 ACP 会话 probe-1 上（夹具按 sessionId 校验）
    client.prompt("p1", &session, "hi");
    let events = client.collect_until(
        |event| event["kind"].as_str() == Some("turn_completed"),
        TIMEOUT,
    );
    assert!(
        events
            .iter()
            .any(|event| block_text(event) == Some("hello")),
        "{events:?}"
    );
    let _ = client.shutdown();
}

#[test]
fn probe_waits_for_a_late_config_option_update() {
    let mut client = Client::spawn_probe("probe-late.jsonl");
    client.initialize();
    // 初始应答只有 modes：先升级 agents.list，等宽限内的 config_option_update 补模型
    client.wait_event(|event| {
        event["kind"].as_str() == Some("capabilities_changed")
            && event["capabilities"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some("agents.list")))
    });

    // 换个目录，避免接手探测会话，让真实建会话的 session/new 触发补报
    let created = client
        .call(
            "c1",
            "session.create",
            json!({"cwd": env!("CARGO_MANIFEST_DIR")}),
        )
        .expect("session.create");
    assert_eq!(created["session"]["id"], "s-1");
    client.wait_kind("session_created");

    let changed = client.wait_event(|event| {
        event["kind"].as_str() == Some("capabilities_changed")
            && event["capabilities"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some("models.list")))
    });
    assert_capability_set(changed["capabilities"].as_array().expect("capabilities"));
    let models = client
        .call("m1", "models.list", json!({}))
        .expect("models.list");
    assert_eq!(models["models"].as_array().expect("models").len(), 2);
    let _ = client.shutdown();
}
