//! 脚本化 ACP agent：按 JSONL 回放应答、通知与反向请求
//!
//! 用法：fake-acp-agent <script.jsonl>

use std::io::{BufRead, BufReader, Write};
use std::process::exit;
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Step {
    /// 期待一个请求并回固定结果
    Expect {
        method: String,
        /// 只校验给出的字段；不匹配就退出，测试会看到后续请求无应答
        #[serde(default, rename = "paramsMatch")]
        params_match: Option<Value>,
        /// 要求 params 与之完全相等；用来断言某个字段确实没下发
        #[serde(default, rename = "paramsExact")]
        params_exact: Option<Value>,
        /// 给了就回 JSON-RPC 错误，`reply` 被忽略
        #[serde(default)]
        error: Option<Value>,
        reply: Value,
    },
    /// 期待一个请求：先发一串通知/请求，再回结果
    On {
        method: String,
        #[serde(default, rename = "paramsMatch")]
        params_match: Option<Value>,
        #[serde(default)]
        error: Option<Value>,
        #[serde(default)]
        emit: Vec<Emit>,
        reply: Value,
        /// 发完 emit 后等这个通知（例如 `session/cancel`）再回结果
        #[serde(default, rename = "awaitMethod")]
        await_method: Option<String>,
    },
    /// 消费一个请求但永不回应，用于超时用例
    Hang { method: String },
    /// 不期待方法，直接写一行原始文本
    Raw { line: String },
    /// 退出
    Exit { code: i32 },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Emit {
    #[serde(default)]
    delay_ms: u64,
    #[serde(default)]
    notification: Option<String>,
    #[serde(default)]
    request: Option<String>,
    /// 反向请求要求 client 回错误（能力未声明的方法）
    #[serde(default)]
    expect_error: bool,
    #[serde(default)]
    params: Value,
}

/// 期待 client 请求的处理步骤；按方法取第一个未消费的
enum Handler {
    Expect {
        method: String,
        params_match: Option<Value>,
        params_exact: Option<Value>,
        error: Option<Value>,
        reply: Value,
    },
    On {
        method: String,
        params_match: Option<Value>,
        error: Option<Value>,
        emit: Vec<Emit>,
        reply: Value,
        await_method: Option<String>,
    },
    Hang {
        method: String,
    },
}

impl Handler {
    fn method(&self) -> &str {
        match self {
            Self::Expect { method, .. } | Self::On { method, .. } | Self::Hang { method } => method,
        }
    }
}

struct FakeAgent {
    raw: Vec<String>,
    handlers: Vec<Handler>,
    exit_code: Option<i32>,
    next_request: u64,
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: fake-acp-agent <script.jsonl>");
        exit(2);
    });
    let script = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        eprintln!("cannot read script {path}: {error}");
        exit(2);
    });
    let steps: Vec<Step> = script
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("bad step: {error}")))
        .collect();

    let mut raw = Vec::new();
    let mut handlers = Vec::new();
    let mut exit_code = None;
    for step in steps {
        match step {
            Step::Raw { line } => raw.push(line),
            Step::Expect {
                method,
                params_match,
                params_exact,
                error,
                reply,
            } => handlers.push(Handler::Expect {
                method,
                params_match,
                params_exact,
                error,
                reply,
            }),
            Step::On {
                method,
                params_match,
                error,
                emit,
                reply,
                await_method,
            } => handlers.push(Handler::On {
                method,
                params_match,
                error,
                emit,
                reply,
                await_method,
            }),
            Step::Hang { method } => handlers.push(Handler::Hang { method }),
            Step::Exit { code } => exit_code = Some(code),
        }
    }

    let mut agent = FakeAgent {
        raw,
        handlers,
        exit_code,
        next_request: 1,
    };
    agent.serve();
}

impl FakeAgent {
    fn serve(&mut self) {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        let stdout = std::io::stdout();

        for line in &self.raw {
            write_line(&stdout, line);
        }

        loop {
            if self.handlers.is_empty()
                && let Some(code) = self.exit_code
            {
                exit(code);
            }

            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Some(message) = serde_json::from_str::<Value>(line).ok() else {
                continue;
            };

            if message.get("method").is_none() {
                // client 对我们发起的请求的应答；由等待方消费，这里忽略
                continue;
            }
            let method = message["method"].as_str().unwrap_or_default().to_owned();
            let Some(id) = message.get("id").cloned() else {
                // 通知：session/cancel 之类
                continue;
            };

            match self.take_step(&method) {
                Some(Handler::Expect {
                    params_match,
                    params_exact,
                    error,
                    reply,
                    ..
                }) => {
                    self.check_params(
                        &method,
                        params_match.as_ref(),
                        params_exact.as_ref(),
                        &message,
                    );
                    match error {
                        Some(error) => respond_error(&stdout, &id, error),
                        None => respond(&stdout, &id, reply),
                    }
                }
                Some(Handler::On {
                    params_match,
                    error,
                    emit,
                    reply,
                    await_method,
                    ..
                }) => {
                    self.check_params(&method, params_match.as_ref(), None, &message);
                    for item in emit {
                        self.run_emit(&mut reader, &stdout, &item);
                    }
                    if let Some(method) = await_method
                        && !self.wait_method(&mut reader, &method)
                    {
                        eprintln!("client closed while waiting for {method}");
                        exit(9);
                    }
                    match error {
                        Some(error) => respond_error(&stdout, &id, error),
                        None => respond(&stdout, &id, reply),
                    }
                }
                Some(Handler::Hang { .. }) => {
                    // 不回应被挂起的请求；读到 EOF（桥退出）就结束，避免留下孤儿进程
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        line.clear();
                    }
                    return;
                }
                None => {
                    error(&stdout, &id, -32601, "method not found");
                }
            }
        }
    }

    /// 只比较给出的字段（`expected`）或要求完全相等（`exact`）；用于断言桥真的下发了正确的参数
    fn check_params(
        &self,
        method: &str,
        expected: Option<&Value>,
        exact: Option<&Value>,
        message: &Value,
    ) {
        let actual = message.get("params").unwrap_or(&Value::Null);
        if let Some(exact) = exact
            && exact != actual
        {
            eprintln!("params must equal {exact} for {method}: got {actual}");
            exit(9);
        }
        let Some(expected) = expected else {
            return;
        };
        if !subset(expected, actual) {
            eprintln!("params mismatch for {method}: expected {expected}, got {actual}");
            exit(9);
        }
    }

    fn take_step(&mut self, method: &str) -> Option<Handler> {
        let index = self
            .handlers
            .iter()
            .position(|handler| handler.method() == method)?;
        Some(self.handlers.remove(index))
    }

    fn run_emit(&mut self, reader: &mut impl BufRead, stdout: &std::io::Stdout, item: &Emit) {
        if item.delay_ms > 0 {
            thread::sleep(Duration::from_millis(item.delay_ms));
        }
        if let Some(method) = &item.notification {
            let payload = json!({
                "jsonrpc": "2.0",
                "method": method,
                "params": item.params,
            });
            write_line(stdout, &payload.to_string());
            return;
        }
        if let Some(method) = &item.request {
            let id = format!("s-{}", self.next_request);
            self.next_request += 1;
            let payload = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": item.params,
            });
            write_line(stdout, &payload.to_string());
            let Some(response) = self.wait_response(reader, &id) else {
                eprintln!("client closed while waiting for {method}");
                exit(9);
            };
            let is_error = response.get("error").is_some();
            if is_error != item.expect_error {
                eprintln!("unexpected response for {method}: {response}");
                exit(9);
            }
        }
    }

    /// 等一个通知；期间收到的请求一律回 method not found
    fn wait_method(&mut self, reader: &mut impl BufRead, expected: &str) -> bool {
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return false;
            }
            let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            let Some(method) = value.get("method").and_then(Value::as_str) else {
                continue;
            };
            if method == expected {
                return true;
            }
            if let Some(id) = value.get("id") {
                error(&std::io::stdout(), id, -32601, "unexpected request");
            }
        }
    }

    fn wait_response(&mut self, reader: &mut impl BufRead, expected: &str) -> Option<Value> {
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return None;
            }
            let value: Value = serde_json::from_str(line.trim()).ok()?;
            let Some(id) = value.get("id").cloned() else {
                continue;
            };
            if value.get("method").is_some() {
                // 期间收到的 client 请求：不参与脚本，直接回 method not found
                error(&std::io::stdout(), &id, -32601, "unexpected request");
                continue;
            }
            if id == json!(expected) {
                return Some(value);
            }
        }
    }
}

/// 递归子集匹配：对象只要求给出的键存在且相等，数组按长度逐项比较
fn subset(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Object(want), Value::Object(have)) => want
            .iter()
            .all(|(key, value)| have.get(key).is_some_and(|other| subset(value, other))),
        (Value::Array(want), Value::Array(have)) => {
            want.len() == have.len()
                && want
                    .iter()
                    .zip(have)
                    .all(|(value, other)| subset(value, other))
        }
        _ => expected == actual,
    }
}

fn respond(stdout: &std::io::Stdout, id: &Value, result: Value) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    });
    write_line(stdout, &payload.to_string());
}

fn respond_error(stdout: &std::io::Stdout, id: &Value, error: Value) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": error,
    });
    write_line(stdout, &payload.to_string());
}

fn error(stdout: &std::io::Stdout, id: &Value, code: i64, message: &str) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    });
    write_line(stdout, &payload.to_string());
}

fn write_line(stdout: &std::io::Stdout, line: &str) {
    let mut handle = stdout.lock();
    let _ = writeln!(handle, "{line}");
    let _ = handle.flush();
}
