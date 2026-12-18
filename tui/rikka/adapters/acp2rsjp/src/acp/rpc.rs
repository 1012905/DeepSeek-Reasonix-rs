//! JSON-RPC 关联与分发
//!
//! 读线程只解析信封并分发：响应唤醒等待者，通知与反向请求交给上层

use std::collections::HashMap;
use std::io::BufRead;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use agent_client_protocol_schema::v1::RequestId;
use serde_json::{Map, Value, json};

use super::Error;
use super::transport::{AgentProcess, SpawnSpec};

#[derive(Debug, Clone)]
pub enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: RequestId,
        method: String,
        params: Value,
    },
    /// 无法解析的帧；连接继续，由上层决定是否记录
    Malformed(String),
    /// 一个响应已经完成分发。标记与通知共用入站通道，上层据此确认
    /// 该响应之前的更新都已处理（prompt 响应可能先于最后几条 update 到达）
    Marker(u64),
}

type Outcome = Result<(Value, u64), Error>;

type Pending = Mutex<HashMap<String, Sender<Outcome>>>;

struct Inner {
    process: Arc<AgentProcess>,
    next_id: AtomicU64,
    markers: AtomicU64,
    pending: Arc<Pending>,
}

/// 线程安全的连接面。入站消息由 `connect` 返回的接收端独享
#[derive(Clone)]
pub struct Connection {
    inner: Arc<Inner>,
}

impl Connection {
    pub fn connect(spec: &SpawnSpec) -> Result<(Self, Receiver<Incoming>), Error> {
        let process = AgentProcess::spawn(spec)?;
        let stdout = process
            .take_stdout()
            .ok_or_else(|| Error::Spawn("agent stdout already taken".to_owned()))?;

        let (incoming_tx, incoming_rx) = channel::<Incoming>();
        let pending = Arc::new(Pending::new(HashMap::new()));
        let inner = Arc::new(Inner {
            process: Arc::clone(&process),
            next_id: AtomicU64::new(1),
            markers: AtomicU64::new(0),
            pending: Arc::clone(&pending),
        });

        let reader_pending = Arc::clone(&pending);
        let reader_markers = Arc::clone(&inner);
        let reader_tx = incoming_tx.clone();
        thread::spawn(move || {
            let reader = std::io::BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                if line.trim().is_empty() {
                    continue;
                }
                dispatch_line(&line, &reader_pending, &reader_markers.markers, &reader_tx);
            }
            // 连接结束：唤醒所有等待者，再通知上层
            if let Ok(mut pending) = reader_pending.lock() {
                for (_, waiter) in pending.drain() {
                    let _ = waiter.send(Err(Error::Closed));
                }
            }
            let _ = reader_tx.send(Incoming::Malformed("agent stdout closed".to_owned()));
        });

        Ok((Self { inner }, incoming_rx))
    }

    /// 发请求并等待响应；超时后移除等待者，迟到的响应被丢弃
    pub fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, Error> {
        self.call_marked(method, params, timeout)
            .map(|(value, _)| value)
    }

    /// 同 [`call`](Self::call)，并返回响应标记；上层可用它等待该响应之前的入站通知
    pub fn call_marked(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<(Value, u64), Error> {
        let sequence = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let id = format!("c-{sequence}");
        let (waiter, wait_rx) = channel();
        if let Ok(mut pending) = self.inner.pending.lock() {
            pending.insert(id.clone(), waiter);
        }

        let mut message = Map::new();
        message.insert("jsonrpc".to_owned(), json!("2.0"));
        message.insert("id".to_owned(), json!(id));
        message.insert("method".to_owned(), json!(method));
        if !params.is_null() {
            message.insert("params".to_owned(), params);
        }

        if let Err(error) = self
            .inner
            .process
            .send_line(&Value::Object(message).to_string())
        {
            if let Ok(mut pending) = self.inner.pending.lock() {
                pending.remove(&id);
            }
            return Err(error);
        }

        match wait_rx.recv_timeout(timeout) {
            Ok(outcome) => outcome,
            Err(_) => {
                if let Ok(mut pending) = self.inner.pending.lock() {
                    pending.remove(&id);
                }
                Err(Error::Timeout(method.to_owned()))
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), Error> {
        let mut message = Map::new();
        message.insert("jsonrpc".to_owned(), json!("2.0"));
        message.insert("method".to_owned(), json!(method));
        if !params.is_null() {
            message.insert("params".to_owned(), params);
        }
        self.inner
            .process
            .send_line(&Value::Object(message).to_string())
    }

    pub fn respond(&self, id: &RequestId, result: Value) -> Result<(), Error> {
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        });
        self.inner.process.send_line(&message.to_string())
    }

    pub fn respond_error(&self, id: &RequestId, code: i64, message: &str) -> Result<(), Error> {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message },
        });
        self.inner.process.send_line(&payload.to_string())
    }

    pub fn kill(&self) {
        self.inner.process.kill();
    }

    /// 关闭 agent stdin 并等待退出；超时返回 `None`，由调用方决定是否 kill
    pub fn shutdown(&self, timeout: Duration) -> Option<i32> {
        self.inner.process.close_stdin();
        self.inner.process.wait_timeout(timeout)
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.inner.process.try_wait()
    }
}

fn dispatch_line(line: &str, pending: &Pending, markers: &AtomicU64, incoming: &Sender<Incoming>) {
    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(error) => {
            let _ = incoming.send(Incoming::Malformed(format!("invalid json: {error}")));
            return;
        }
    };
    let Some(object) = value.as_object() else {
        let _ = incoming.send(Incoming::Malformed("frame is not an object".to_owned()));
        return;
    };

    let id = object.get("id").filter(|value| !value.is_null());
    let method = object.get("method").and_then(Value::as_str);

    match (id, method) {
        (Some(id), Some(method)) => {
            let Ok(id) = serde_json::from_value::<RequestId>(id.clone()) else {
                let _ = incoming.send(Incoming::Malformed("invalid request id".to_owned()));
                return;
            };
            let params = object.get("params").cloned().unwrap_or(Value::Null);
            let _ = incoming.send(Incoming::Request {
                id,
                method: method.to_owned(),
                params,
            });
        }
        (Some(id), None) => {
            let Ok(id) = serde_json::from_value::<RequestId>(id.clone()) else {
                return;
            };
            // 标记先于唤醒等待者入队：上层收到响应时，之前的通知一定排在标记之前
            let token = markers.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = incoming.send(Incoming::Marker(token));
            let waiter = pending
                .lock()
                .ok()
                .and_then(|mut pending| pending.remove(&id.to_string()));
            let Some(waiter) = waiter else {
                return;
            };
            let outcome = match object.get("error") {
                Some(error) => Err(rpc_error(error)),
                None => Ok(object.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = waiter.send(outcome.map(|value| (value, token)));
        }
        (None, Some(method)) => {
            let params = object.get("params").cloned().unwrap_or(Value::Null);
            let _ = incoming.send(Incoming::Notification {
                method: method.to_owned(),
                params,
            });
        }
        (None, None) => {
            let _ = incoming.send(Incoming::Malformed(
                "frame has neither id nor method".to_owned(),
            ));
        }
    }
}

fn rpc_error(value: &Value) -> Error {
    let code = value.get("code").and_then(Value::as_i64).unwrap_or(-32603);
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown agent error")
        .to_owned();
    Error::Rpc {
        code,
        message,
        data: value.get("data").cloned(),
    }
}
