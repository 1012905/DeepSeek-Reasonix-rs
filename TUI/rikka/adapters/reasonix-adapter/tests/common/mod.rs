//! 测试夹具：假的 Studio host，以及驱动适配器进程的 stdio 壳。
//!
//! host 走真实契约：进程独立、第一行 stdout 是握手、stdin 是租约。适配器不
//! 认识任何“测试模式”，它只是拿 `--host-bin` 指向这个夹具；夹具自己的脚本
//! 通过启动环境传进去，和适配器的参数面无关。

#![allow(dead_code)]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// 夹具 host 的可执行文件：适配器只认命令行给的路径。
pub fn host_bin() -> &'static str {
    env!("CARGO_BIN_EXE_fake-studio-host")
}

pub struct FakeHost {
    dir: tempfile::TempDir,
    fixture: PathBuf,
    log: PathBuf,
}

impl FakeHost {
    pub fn start(runtimes: Value, status: Value) -> Self {
        Self::start_with_tree(runtimes, status, json!([]))
    }

    pub fn start_with_tree(runtimes: Value, status: Value, tree: Value) -> Self {
        Self::scripted(json!({
            "routes": standard_routes(&runtimes, &status, &tree),
            // 按路径打开的会话拿到 r2：其余路由与 r1 同型
            "alias": {"/rt/r2/": "/rt/r1/"},
            "sse": {
                "/rt/r1/events": [{
                    "before": [{"id": 1, "data": {"kind": "stream_watermark", "seq": 1}}],
                    "wait_for_submit": true,
                    "after": [
                        {"id": 2, "data": {"kind": "turn_started", "text": "live prompt", "msgIndex": 99}},
                        {"id": 3, "data": {"kind": "text", "text": "hello"}},
                        {"id": 4, "data": {"kind": "turn_done", "workStartedAt": 100, "workDurationMs": 20}}
                    ],
                    "hold": true
                }]
            }
        }))
    }

    /// 完全由调用方给 fixture：路由与 SSE 脚本都自己写。
    pub fn scripted(fixture: Value) -> Self {
        let dir = tempfile::tempdir().expect("fake host dir");
        let fixture_path = dir.path().join("fixture.json");
        std::fs::write(&fixture_path, fixture.to_string()).expect("write fixture");
        let log = dir.path().join("requests.log");
        Self {
            dir,
            fixture: fixture_path,
            log,
        }
    }

    /// host 的 data 目录：适配器要把它传给 host，测试也据此确认环境。
    pub fn host_home(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    /// 适配器启动参数：host 程序路径只从命令行来；测试不 hook 本机 GUI。
    pub fn adapter_args(&self) -> Vec<String> {
        vec![
            "--host-bin".into(),
            host_bin().into(),
            "--host-home".into(),
            self.host_home().to_string_lossy().into_owned(),
            "--no-gui-hook".into(),
        ]
    }

    /// 夹具脚本走环境：适配器的参数面里没有、也不该有这些东西。
    pub fn env(&self) -> Vec<(String, String)> {
        vec![
            (
                "FAKE_HOST_FIXTURE".into(),
                self.fixture.to_string_lossy().into_owned(),
            ),
            (
                "FAKE_HOST_LOG".into(),
                self.log.to_string_lossy().into_owned(),
            ),
        ]
    }

    /// 起好适配器进程，参数与环境都替调用方接上。
    pub fn adapter(&self) -> AdapterProcess {
        AdapterProcess::spawn_with_env(&self.adapter_args(), &self.env())
    }

    /// 假 host 记录的请求行（首行是它看到的 `REASONIX_HOME`）。
    pub fn requests(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// 整行匹配的请求计数（SSE 与 replay 只差一行，用精确匹配分开）。
    pub fn count(&self, line: &str) -> usize {
        self.requests()
            .iter()
            .filter(|recorded| recorded.as_str() == line)
            .count()
    }

    pub fn count_prefix(&self, prefix: &str) -> usize {
        self.requests()
            .iter()
            .filter(|recorded| recorded.starts_with(prefix))
            .count()
    }
}

/// 夹具 host 的标准路由。`goal.rs` 会在它上面补目标相关的路由与应答
pub fn standard_routes(runtimes: &Value, status: &Value, tree: &Value) -> Value {
    json!([
        {"method": "GET", "path": "/runtimes", "body": runtimes},
        {"method": "GET", "path": "/tree", "body": tree},
        {"method": "POST", "path": "/runtimes", "body": {
            "id": "r2", "root": "C:\\new", "name": "new", "sessionPath": null
        }},
        {"method": "GET", "path": "/rt/r1/status", "body": status},
        {"method": "GET", "path": "/rt/r2/status", "body": {
            "label": "new", "running": false, "cwd": "C:\\new", "modelRef": "deepseek", "effort": "high"
        }},
        {"method": "GET", "path": "/rt/r1/events/replay", "body": {
            "frames": [], "complete": true, "watermark": 1
        }},
        {"method": "GET", "path_prefix": "/rt/r1/history/page", "body": {
            "messages": [
                {"role": "user", "content": "old question", "msgIndex": 1, "createdAt": 100},
                {"role": "assistant", "content": "old answer", "msgIndex": 2, "workDurationMs": 20}
            ],
            "nextCursor": null,
            "turnStartedAt": null
        }},
        {"method": "POST", "path": "/rt/r1/submit", "status": 202},
        {"method": "POST", "path": "/rt/r1/inbox/items", "status": 202, "body": {
            "itemId": "item-1", "disposition": "queued", "paused": false
        }},
        {"method": "GET", "path_prefix": "/models", "body": models_body()},
        {"method": "GET", "path": "/rt/r1/todos", "body": [
            {"content": "first", "status": "completed"},
            {"content": "second", "status": "in_progress", "activeForm": "working"}
        ]},
        {"method": "GET", "path": "/rt/r1/subagents", "body": [
            {"ref": "sub-1", "name": "worker", "state": "running", "parentCall": "call-1"}
        ]},
        {"method": "POST", "path": "/rt/r1/model", "status": 204},
        {"method": "POST", "path": "/rt/r1/effort", "status": 204},
        {"method": "POST", "path": "/rt/r1/tool-approval-mode", "status": 204,
         "expect": {"mode": "yolo"}},
        {"method": "POST", "path": "/rt/r1/compact", "body": {"compacted": true}},
        {"method": "POST", "path": "/rt/r1/approve", "status": 204},
        {"method": "POST", "path": "/rt/r1/answer", "status": 204},
        {"method": "POST", "path": "/rt/r1/cancel", "status": 204},
        {"method": "GET", "path": "/rt/r1/inbox", "body": {"items": [
            {"id": "item-1", "intent": "followup", "state": "queued"},
            {"id": "item-2", "intent": "steer", "state": "steer_accepted"}
        ]}},
        {"method": "DELETE", "path_prefix": "/rt/r1/inbox/items/", "status": 204}
    ])
}

fn models_body() -> Value {
    json!({"models": [{
        "ref": "deepseek/deepseek-flash",
        "provider": "deepseek",
        "displayName": "DeepSeek",
        "model": "deepseek-flash",
        "modelShort": "flash",
        "default": true,
        "efforts": ["low", "high"]
    }]})
}

pub struct AdapterProcess {
    child: Arc<Mutex<Child>>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    /// 等某个 id 时让路的其它消息，读事件时再按原顺序取出
    pending: VecDeque<Value>,
}

impl AdapterProcess {
    pub fn spawn(args: &[String]) -> Self {
        Self::spawn_with_env(args, &[])
    }

    pub fn spawn_with_env(args: &[String], env: &[(String, String)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_reasonix-adapter"));
        command
            .args(args)
            .envs(env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = command.spawn().expect("spawn adapter");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child: Arc::new(Mutex::new(child)),
            stdin,
            stdout,
            pending: VecDeque::new(),
        }
    }

    pub fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").expect("write request");
        self.stdin.flush().expect("flush request");
    }

    pub fn send_raw(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").expect("write raw request");
        self.stdin.flush().expect("flush raw request");
    }

    /// 读一行响应；超时就杀进程，免得测试挂死。
    pub fn read(&mut self) -> Value {
        match self.pending.pop_front() {
            Some(message) => message,
            None => self.next_line(),
        }
    }

    /// 只从管道取下一行，不碰 pending：等某个 id 时靠它保证有进展。
    fn next_line(&mut self) -> Value {
        let deadline = Instant::now() + READ_TIMEOUT;
        let done = Arc::new(AtomicBool::new(false));
        let watch_done = Arc::clone(&done);
        let watch_child = Arc::clone(&self.child);
        let watchdog = thread::spawn(move || {
            while !watch_done.load(Ordering::SeqCst) {
                if Instant::now() >= deadline {
                    let _ = watch_child.lock().expect("child lock").kill();
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
        });
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line);
        done.store(true, Ordering::SeqCst);
        watchdog.join().expect("watchdog join");
        read.expect("read response");
        assert!(
            !line.is_empty(),
            "adapter closed stdout or did not answer within {}s",
            READ_TIMEOUT.as_secs()
        );
        serde_json::from_str(&line).expect("response is json")
    }

    pub fn read_id(&mut self, id: &str) -> Value {
        let index = self
            .pending
            .iter()
            .position(|value| value.get("id").and_then(Value::as_str) == Some(id));
        if let Some(index) = index {
            return self.pending.remove(index).expect("pending index");
        }
        loop {
            // 事件可能先于响应到达：让路而不是丢掉
            let value = self.next_line();
            if value.get("id").and_then(Value::as_str) == Some(id) {
                return value;
            }
            self.pending.push_back(value);
        }
    }

    pub fn read_event(&mut self) -> Value {
        let index = self
            .pending
            .iter()
            .position(|value| value.get("method").and_then(Value::as_str) == Some("event"));
        if let Some(index) = index {
            return self.pending.remove(index).expect("pending index");
        }
        loop {
            let value = self.next_line();
            if value.get("method").and_then(Value::as_str) == Some("event") {
                return value;
            }
            self.pending.push_back(value);
        }
    }

    pub fn wait(self) -> ExitStatus {
        self.child
            .lock()
            .expect("child lock")
            .wait()
            .expect("adapter exit")
    }
}

impl Drop for AdapterProcess {
    fn drop(&mut self) {
        let mut child = self.child.lock().expect("child lock");
        let _ = child.kill();
        let _ = child.wait();
    }
}
