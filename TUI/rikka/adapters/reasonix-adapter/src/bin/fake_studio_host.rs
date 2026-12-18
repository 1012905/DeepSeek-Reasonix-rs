//! 假 Studio host：按 fixture 应答 HTTP，第一行 stdout 打印真实形状的握手。
//!
//! 用法：`fake-studio-host --fixture <path.json> [--log <path>]`，或把同样两项
//! 放进 `FAKE_HOST_FIXTURE` / `FAKE_HOST_LOG`（适配器只给程序路径，不给参数）。
//!
//! fixture 形制
//!
//! ```json
//! {
//!   "routes": [
//!     {"method": "GET", "path": "/runtimes", "body": []},
//!     {"path_prefix": "/rt/r1/history/page", "body": {"messages": []}},
//!     {"method": "POST", "path": "/rt/r1/submit", "status": 202},
//!     {"method": "GET", "path": "/providers", "sequence": [[], [{"name": "acme"}]]}
//!   ],
//!   "alias": {"/rt/r2/": "/rt/r1/"},
//!   "sse": {
//!     "/rt/r1/events": [
//!       {"before": [{"id": 1, "data": {"kind": "stream_watermark", "seq": 1}}],
//!        "wait_for_submit": true,
//!        "after": [{"id": 2, "data": {"kind": "text", "text": "hi"}}],
//!        "hold": true}
//!     ]
//!   }
//! }
//! ```
//!
//! 每个请求都要过 loopback 门（Host/Origin/Cookie 三者都对），与上游 host 一致。
//! stdin 是父进程租约：读到 EOF 就退出。`--log` 逐行记录请求，测试据此计数。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::exit;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

/// 与真实 host 同形：32 字节随机数的 hex 展开
const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
/// 等 submit 的上限：脚本要时序时用，超时就不再等
const SUBMIT_WAIT: Duration = Duration::from_secs(10);

/// 请求日志：每个请求一行，测试据此计数
static LOG: OnceLock<Mutex<std::fs::File>> = OnceLock::new();

#[derive(Debug, Deserialize)]
struct Fixture {
    #[serde(default)]
    routes: Vec<Route>,
    /// 运行时别名前缀：`{"/rt/r2/": "/rt/r1/"}` 让按路径打开的会话复用同一套应答
    #[serde(default)]
    alias: HashMap<String, String>,
    #[serde(default)]
    sse: HashMap<String, Vec<SseScript>>,
}

#[derive(Debug, Deserialize)]
struct Route {
    #[serde(default = "get")]
    method: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    path_prefix: Option<String>,
    #[serde(default = "ok")]
    status: u16,
    #[serde(default)]
    body: Option<Value>,
    /// 依次应答；用完后重复最后一项，适合“创建后列表里才出现”的流程
    #[serde(default)]
    sequence: Vec<Value>,
    #[serde(skip)]
    cursor: AtomicUsize,
    /// 原样写回的纯文本应答（模拟真实 host 的 `http.Error`）
    #[serde(default)]
    text: Option<String>,
    /// 请求体必须包含的字段，放错 body 的调用会拿到 400
    #[serde(default)]
    expect: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
struct SseScript {
    #[serde(default)]
    before: Vec<Frame>,
    #[serde(default)]
    wait_for_submit: bool,
    #[serde(default)]
    after: Vec<Frame>,
    #[serde(default)]
    hold: bool,
}

#[derive(Debug, Deserialize)]
struct Frame {
    #[serde(default)]
    id: Option<u64>,
    data: Value,
}

fn get() -> String {
    "GET".into()
}

fn ok() -> u16 {
    200
}

struct State {
    fixture: Fixture,
    submitted: AtomicBool,
    connections: Mutex<HashMap<String, usize>>,
}

fn main() {
    let mut fixture_path = None;
    let mut log = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fixture" => fixture_path = args.next(),
            "--log" => log = args.next().map(PathBuf::from),
            other => {
                eprintln!("fake-studio-host: unknown argument `{other}`");
                exit(2);
            }
        }
    }
    // 适配器只给 --host-bin，不给参数：脚本也可以走环境
    let fixture_path = fixture_path
        .or_else(|| std::env::var("FAKE_HOST_FIXTURE").ok())
        .unwrap_or_else(|| {
            eprintln!("fake-studio-host: --fixture <path.json> or FAKE_HOST_FIXTURE is required");
            exit(2);
        });
    let log = log.or_else(|| std::env::var("FAKE_HOST_LOG").ok().map(PathBuf::from));
    open_log(log);
    // 连接线程 panic 时只剩一条断掉的流，日志里要留下原因
    std::panic::set_hook(Box::new(|info| note(&format!("panic: {info}"))));

    let raw = std::fs::read_to_string(&fixture_path)
        .unwrap_or_else(|error| fatal(&format!("read fixture {fixture_path}: {error}")));
    let fixture: Fixture = serde_json::from_str(&raw)
        .unwrap_or_else(|error| fatal(&format!("parse fixture {fixture_path}: {error}")));

    let listener = TcpListener::bind("127.0.0.1:0")
        .unwrap_or_else(|error| fatal(&format!("bind loopback: {error}")));
    let port = listener
        .local_addr()
        .unwrap_or_else(|error| fatal(&format!("local addr: {error}")))
        .port();
    let origin = format!("http://127.0.0.1:{port}");
    let state = std::sync::Arc::new(State {
        fixture,
        submitted: AtomicBool::new(false),
        connections: Mutex::new(HashMap::new()),
    });
    note(&format!(
        "home {}",
        std::env::var("REASONIX_HOME").unwrap_or_default()
    ));
    note(&format!("origin {origin}"));

    // 握手必须先于任何日志：shell 读的就是第一行
    println!(
        "{}",
        json!({"version": 1, "origin": origin, "token": TOKEN})
    );
    std::io::stdout().flush().expect("flush handshake");

    // stdin 是租约：父进程一关，这里就退出
    thread::spawn(|| {
        let mut sink = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut sink);
        exit(0);
    });

    for connection in listener.incoming() {
        let Ok(stream) = connection else { continue };
        let state = std::sync::Arc::clone(&state);
        let origin = origin.clone();
        thread::spawn(move || serve(stream, &state, &origin));
    }
}

fn open_log(path: Option<PathBuf>) {
    let Some(path) = path else { return };
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let _ = LOG.set(Mutex::new(file));
}

fn note(line: &str) {
    let Some(log) = LOG.get() else { return };
    let Ok(mut file) = log.lock() else { return };
    let _ = writeln!(file, "{line}");
}

fn fatal(message: &str) -> ! {
    eprintln!("fake-studio-host: {message}");
    exit(1);
}

fn serve(mut stream: TcpStream, state: &State, origin: &str) {
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    let authority = origin.trim_start_matches("http://");
    let lower = request.raw.to_ascii_lowercase();
    if !lower.contains(&format!("host: {authority}"))
        || !lower.contains(&format!("origin: {origin}"))
        || !lower.contains(&format!("cookie: reasonix_token={TOKEN}"))
    {
        respond(&mut stream, 403, None, None);
        return;
    }
    note(&format!("{} {}", request.method, request.path));
    if request.method == "POST" && request.path.ends_with("/submit") {
        state.submitted.store(true, Ordering::SeqCst);
    }
    let path = resolve_path(&state.fixture, &request.method, &request.path);
    if let Some(script) = next_script(state, &path) {
        stream_events(&mut stream, state, &script);
        return;
    }
    match route(&state.fixture, &request.method, &path) {
        Some(route) => {
            if let Some(expect) = &route.expect {
                let actual = request
                    .body
                    .as_deref()
                    .and_then(|body| serde_json::from_str::<Value>(body).ok());
                if !actual
                    .as_ref()
                    .is_some_and(|actual| expects(expect, actual))
                {
                    note(&format!("expect-mismatch {}", request.path));
                    respond(
                        &mut stream,
                        400,
                        None,
                        Some("request body does not match fixture expectation"),
                    );
                    return;
                }
            }
            let body = if route.sequence.is_empty() {
                route.body.as_ref()
            } else {
                let index = route.cursor.fetch_add(1, Ordering::Relaxed);
                route.sequence.get(index).or_else(|| route.sequence.last())
            };
            respond(&mut stream, route.status, body, route.text.as_deref())
        }
        None => respond(&mut stream, 404, Some(&json!({})), None),
    }
}

/// `expect` 是子集匹配：只要求列出的字段存在且相等
fn expects(expect: &Value, actual: &Value) -> bool {
    match expect {
        Value::Object(fields) => fields
            .iter()
            .all(|(key, value)| actual.get(key).is_some_and(|actual| expects(value, actual))),
        _ => expect == actual,
    }
}

/// 原路径有精确路由就照旧；否则按别名前缀改写（`/rt/r2/...` → `/rt/r1/...`）。
fn resolve_path(fixture: &Fixture, method: &str, path: &str) -> String {
    let exact = fixture.routes.iter().any(|route| {
        route.method.eq_ignore_ascii_case(method) && route.path.as_deref() == Some(path)
    });
    if exact {
        return path.to_owned();
    }
    for (from, to) in &fixture.alias {
        if let Some(rest) = path.strip_prefix(from.as_str()) {
            return format!("{to}{rest}");
        }
    }
    path.to_owned()
}

fn route<'a>(fixture: &'a Fixture, method: &str, path: &str) -> Option<&'a Route> {
    fixture.routes.iter().find(|route| {
        route.method.eq_ignore_ascii_case(method)
            && match (&route.path, &route.path_prefix) {
                (Some(exact), _) => exact == path,
                (None, Some(prefix)) => path.starts_with(prefix.as_str()),
                (None, None) => false,
            }
    })
}

fn next_script(state: &State, path: &str) -> Option<SseScript> {
    let scripts = state.fixture.sse.get(path)?;
    if scripts.is_empty() {
        return None;
    }
    let mut connections = state.connections.lock().ok()?;
    let seen = connections.entry(path.to_owned()).or_insert(0);
    // 多出来的连接复用最后一条脚本：重连也能拿到一个可用的应答
    let index = (*seen).min(scripts.len() - 1);
    *seen += 1;
    let script = &scripts[index];
    Some(SseScript {
        before: clone_frames(&script.before),
        wait_for_submit: script.wait_for_submit,
        after: clone_frames(&script.after),
        hold: script.hold,
    })
}

fn clone_frames(frames: &[Frame]) -> Vec<Frame> {
    frames
        .iter()
        .map(|frame| Frame {
            id: frame.id,
            data: frame.data.clone(),
        })
        .collect()
}

fn stream_events(stream: &mut TcpStream, state: &State, script: &SseScript) {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    write_frames(stream, &script.before);
    if script.wait_for_submit {
        let deadline = Instant::now() + SUBMIT_WAIT;
        while !state.submitted.load(Ordering::SeqCst) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
    }
    write_frames(stream, &script.after);
    let _ = stream.flush();
    if script.hold {
        loop {
            thread::sleep(Duration::from_millis(200));
        }
    }
}

fn write_frames(stream: &mut TcpStream, frames: &[Frame]) {
    for frame in frames {
        let mut event = String::new();
        if let Some(id) = frame.id {
            event.push_str(&format!("id: {id}\n"));
        }
        event.push_str(&format!("data: {}\n\n", frame.data));
        if stream.write_all(event.as_bytes()).is_err() {
            return;
        }
    }
    let _ = stream.flush();
}

fn respond(stream: &mut TcpStream, status: u16, body: Option<&Value>, text: Option<&str>) {
    let (body, content_type) = match text {
        Some(text) => (text.to_owned(), "text/plain; charset=utf-8"),
        None => (
            body.map(Value::to_string).unwrap_or_default(),
            "application/json",
        ),
    };
    let response = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        reason(status),
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Status",
    }
}

struct Request {
    method: String,
    path: String,
    /// 原始请求头：loopback 门要连 Host/Origin/Cookie 一起看
    raw: String,
    body: Option<String>,
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut raw = Vec::new();
    let mut buffer = [0u8; 2048];
    loop {
        if let Some(position) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            let header_end = position + 4;
            let needed = header_end + content_length(&raw[..position]);
            if raw.len() >= needed {
                let text = String::from_utf8_lossy(&raw).into_owned();
                let mut fields = text.lines().next()?.split_whitespace();
                let body = String::from_utf8_lossy(&raw[header_end..needed]).into_owned();
                return Some(Request {
                    method: fields.next()?.to_owned(),
                    path: fields.next()?.to_owned(),
                    raw: text,
                    body: (!body.is_empty()).then_some(body),
                });
            }
        }
        if raw.len() > 64 * 1024 {
            return None;
        }
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 {
            return None;
        }
        raw.extend_from_slice(&buffer[..read]);
    }
}

fn content_length(head: &[u8]) -> usize {
    let text = String::from_utf8_lossy(head);
    text.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                value.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0)
}
