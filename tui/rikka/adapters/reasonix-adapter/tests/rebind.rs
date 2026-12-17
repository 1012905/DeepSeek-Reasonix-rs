//! host 切换：换连接时保留会话投影，并在新 host 上重建订阅。

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zeroize::Zeroizing;

use reasonix_adapter::host::Endpoint;
use reasonix_adapter::protocol::SessionAttachParams;
use reasonix_adapter::reasonix::{EventSink, Runtime};

const FIXTURE: &str = r#"{
  "routes": [
    {"method": "GET", "path": "/runtimes", "body": [
      {"id": "r1", "root": "C:\\work", "name": "demo", "sessionPath": null}
    ]},
    {"method": "POST", "path": "/runtimes", "body": {
      "id": "r1", "root": "C:\\work", "name": "demo", "sessionPath": null
    }},
    {"method": "GET", "path": "/rt/r1/status", "body": {
      "label": "demo", "running": false, "cwd": "C:\\work", "modelRef": "deepseek", "effort": "high"
    }},
    {"method": "GET", "path": "/rt/r1/events/replay", "body": {
      "frames": [], "complete": true, "watermark": 1
    }},
    {"method": "GET", "path_prefix": "/rt/r1/history/page", "body": {
      "messages": [], "nextCursor": null, "turnStartedAt": null
    }},
    {"method": "GET", "path": "/rt/r1/todos", "body": []},
    {"method": "GET", "path": "/rt/r1/subagents", "body": []}
  ],
  "sse": {
    "/rt/r1/events": [{
      "before": [{"id": 1, "data": {"kind": "stream_watermark", "seq": 1}}],
      "hold": true
    }]
  }
}"#;

/// 子进程 host：stdin 是租约，读握手拿连接信息。
struct FakeHostProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    endpoint: Endpoint,
}

impl Drop for FakeHostProcess {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_host(fixture: &Path, log: &Path) -> FakeHostProcess {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fake-studio-host"))
        .arg("--fixture")
        .arg(fixture)
        .arg("--log")
        .arg(log)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn fake host");
    let stdin = child.stdin.take().expect("host stdin");
    let mut line = String::new();
    BufReader::new(child.stdout.take().expect("host stdout"))
        .read_line(&mut line)
        .expect("read handshake");
    let body: Value = serde_json::from_str(line.trim()).expect("handshake json");
    let origin = body["origin"].as_str().expect("origin").to_owned();
    let token = body["token"].as_str().expect("token").to_owned();
    let pid = child.id();
    FakeHostProcess {
        child,
        stdin: Some(stdin),
        endpoint: Endpoint {
            origin,
            token: Zeroizing::new(token),
            pid: Some(pid),
        },
    }
}

fn wait_for_request(log: &Path, line: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let seen = std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .any(|recorded| recorded == line);
        if seen {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "host never saw `{line}`: {}",
            std::fs::read_to_string(log).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rebind_keeps_the_session_and_resubscribes_on_the_new_host() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = dir.path().join("fixture.json");
    std::fs::write(&fixture, FIXTURE).expect("write fixture");
    // 新 host 的 runtime 编号与旧 host 不同：会话必须按绑定重新打开
    let fixture_b = dir.path().join("fixture-b.json");
    std::fs::write(&fixture_b, FIXTURE.replace("r1", "r2")).expect("write fixture b");

    let log_a = dir.path().join("a.log");
    let log_b = dir.path().join("b.log");
    let host_a = start_host(&fixture, &log_a);
    let (sink, _events) = EventSink::channel(64);
    let mut runtime = Runtime::connect(host_a.endpoint.clone(), sink)
        .await
        .expect("connect to host a");
    let params: SessionAttachParams =
        serde_json::from_value(json!({"session": "r1"})).expect("attach params");
    runtime.attach(&params).await.expect("attach on host a");
    wait_for_request(&log_a, "GET /rt/r1/events");

    let host_b = start_host(&fixture_b, &log_b);
    runtime
        .rebind(host_b.endpoint.clone())
        .await
        .expect("rebind to host b");
    wait_for_request(&log_b, "POST /runtimes");
    wait_for_request(&log_b, "GET /rt/r2/events");
    let sessions = runtime.list_sessions().await.expect("list on host b");
    assert!(
        sessions.iter().any(|session| session.id.as_str() == "r1"),
        "shell id must survive rebind: {:?}",
        sessions
            .iter()
            .map(|session| session.id.as_str())
            .collect::<Vec<_>>()
    );

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rebind_refuses_an_endpoint_that_cannot_be_reached() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = dir.path().join("fixture.json");
    std::fs::write(&fixture, FIXTURE).expect("write fixture");
    let log = dir.path().join("a.log");
    let host = start_host(&fixture, &log);
    let (sink, _events) = EventSink::channel(16);
    let mut runtime = Runtime::connect(host.endpoint.clone(), sink)
        .await
        .expect("connect");

    let unreachable = Endpoint {
        origin: "http://127.0.0.1:1".into(),
        token: Zeroizing::new("0".repeat(64)),
        pid: None,
    };
    runtime
        .rebind(unreachable)
        .await
        .expect_err("unreachable endpoint must be refused");
    runtime.shutdown().await;
}
