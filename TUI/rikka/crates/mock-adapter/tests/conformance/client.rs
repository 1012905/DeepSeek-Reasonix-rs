//! 真实 stdio 客户端：拉起 `mock-adapter` 子进程并按请求/事件读写

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use tui_model::{EventNotification, RequestId, SessionId};
use tui_protocol::{
    ClientInfo, InitializeParams, InitializeResult, Limits, Message, ProtocolVersion,
    ResponseError, SessionCreateParams, SessionCreateResult, decode, method,
};

pub(crate) const TEST_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    inbox: Vec<Message>,
}

impl Client {
    pub(crate) fn spawn(profile: &str, extra: &[&str]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mock-adapter"));
        command
            .args(["--serve", "--profile", profile, "--chunk-delay-ms", "5"])
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn mock adapter");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");
        thread::spawn(move || {
            let _ = BufReader::new(stderr).lines().count();
        });

        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            child,
            stdin,
            lines,
            inbox: Vec::new(),
        }
    }

    pub(crate) fn send(&mut self, message: &Message) {
        let line = tui_protocol::encode_line(message).expect("encode request");
        self.stdin
            .write_all(line.as_bytes())
            .expect("write request");
        self.stdin.flush().expect("flush request");
    }

    pub(crate) fn send_raw(&mut self, line: &str) {
        self.stdin.write_all(line.as_bytes()).expect("write raw");
        self.stdin.write_all(b"\n").expect("write newline");
        self.stdin.flush().expect("flush raw");
    }

    pub(crate) fn initialize(&mut self) -> InitializeResult {
        let id = RequestId::new("init");
        let params = InitializeParams {
            protocol: ProtocolVersion::CURRENT,
            client: ClientInfo {
                name: "conformance".to_owned(),
                version: "0.1.0".to_owned(),
            },
            limits: Limits::default(),
        };
        self.send(&Message::request_typed(id.clone(), method::INITIALIZE, &params).unwrap());
        let (result, error) = self.response(&id);
        assert!(error.is_none(), "initialize failed: {error:?}");
        serde_json::from_value(result.expect("initialize result")).expect("initialize result")
    }

    pub(crate) fn initialize_with(&mut self, id: &str, version: ProtocolVersion) -> ResponseError {
        let params = InitializeParams {
            protocol: version,
            client: ClientInfo {
                name: "conformance".to_owned(),
                version: "0.1.0".to_owned(),
            },
            limits: Limits::default(),
        };
        self.send(
            &Message::request_typed(RequestId::new(id), method::INITIALIZE, &params).unwrap(),
        );
        let (_, error) = self.response(&RequestId::new(id));
        error.expect("expected initialize error")
    }

    pub(crate) fn call<T: Serialize>(
        &mut self,
        id: &str,
        method_name: &str,
        params: &T,
    ) -> Result<Value, ResponseError> {
        self.send(&Message::request_typed(RequestId::new(id), method_name, params).unwrap());
        let (result, error) = self.response(&RequestId::new(id));
        match (result, error) {
            (Some(result), None) => Ok(result),
            (None, Some(error)) => Err(error),
            other => panic!("invalid response shape: {other:?}"),
        }
    }

    pub(crate) fn response(&mut self, id: &RequestId) -> (Option<Value>, Option<ResponseError>) {
        let id = id.clone();
        self.take_match(TEST_TIMEOUT, |message| match message {
            Message::Response {
                id: Some(response_id),
                result,
                error,
            } if response_id == &id => Some((result.clone(), error.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no response for `{id}`"))
    }

    pub(crate) fn wait_for_event<F>(&mut self, mut predicate: F) -> EventNotification
    where
        F: FnMut(&EventNotification) -> bool,
    {
        self.take_match(TEST_TIMEOUT, |message| {
            event_of(message).filter(|event| predicate(event))
        })
        .unwrap_or_else(|| panic!("no matching event"))
    }

    pub(crate) fn assert_no_event<F>(&mut self, mut predicate: F, duration: Duration)
    where
        F: FnMut(&EventNotification) -> bool,
    {
        if self
            .inbox
            .iter()
            .filter_map(event_of)
            .any(|event| predicate(&event))
        {
            panic!("unexpected event in inbox");
        }
        let deadline = Instant::now() + duration;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    let message = decode(&line).expect("decode frame");
                    if let Some(event) = event_of(&message)
                        && predicate(&event)
                    {
                        panic!("unexpected event: {event:?}");
                    }
                    self.inbox.push(message);
                }
                Err(RecvTimeoutError::Timeout) => return,
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("adapter exited while waiting for absence of event")
                }
            }
        }
    }

    pub(crate) fn collect_events(&mut self, duration: Duration) -> Vec<EventNotification> {
        let mut events = Vec::new();
        self.inbox.retain(|message| match event_of(message) {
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
                break;
            }
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    let message = decode(&line).expect("decode frame");
                    if let Some(event) = event_of(&message) {
                        events.push(event);
                    } else {
                        self.inbox.push(message);
                    }
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        events
    }

    pub(crate) fn take_match<T, F>(&mut self, timeout: Duration, mut select: F) -> Option<T>
    where
        F: FnMut(&Message) -> Option<T>,
    {
        if let Some(index) = self
            .inbox
            .iter()
            .position(|message| select(message).is_some())
        {
            let message = self.inbox.remove(index);
            return select(&message);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    let message = decode(&line).expect("decode frame");
                    if let Some(value) = select(&message) {
                        return Some(value);
                    }
                    self.inbox.push(message);
                }
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                    return None;
                }
            }
        }
    }

    pub(crate) fn expect_eof(&mut self, timeout: Duration) -> std::process::ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("adapter did not exit");
            }
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    let message = decode(&line).expect("decode frame");
                    self.inbox.push(message);
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => panic!("adapter did not close stdout"),
            }
        }
        self.child.wait().expect("wait for adapter")
    }

    pub(crate) fn shutdown(&mut self) {
        let id = RequestId::new("shutdown");
        self.send(&Message::request(id.clone(), method::SHUTDOWN, json!({})));
        let (_, error) = self.response(&id);
        assert!(error.is_none(), "shutdown failed: {error:?}");
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn event_of(message: &Message) -> Option<EventNotification> {
    match message {
        Message::Notification {
            method: name,
            params,
        } if name == method::EVENT => serde_json::from_value(params.clone()).ok(),
        _ => None,
    }
}

pub(crate) fn create(client: &mut Client, id: &str) -> SessionMetaView {
    let result = client
        .call(id, method::SESSION_CREATE, &SessionCreateParams::default())
        .expect("session.create");
    let result: SessionCreateResult = serde_json::from_value(result).expect("create result");
    SessionMetaView {
        session: result.session.id,
    }
}

pub(crate) struct SessionMetaView {
    pub(crate) session: SessionId,
}
