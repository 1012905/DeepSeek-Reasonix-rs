mod common;

use std::thread;
use std::time::{Duration, Instant};

use common::FakeHost;
use serde_json::{Value, json};

fn initialize() -> Value {
    json!({
        "jsonrpc":"2.0","id":"r1","method":"initialize",
        "params":{
            "protocol":{"major":2,"minor":0},
            "client":{"name":"adapter-test","version":"0"},
            "limits":{"max_inflight_events_per_session":64,"max_blob_bytes":16777216}
        }
    })
}

/// 第一次连接带一个跳号（4 → 6），第二次连接只推一条实时帧。
fn gap_fixture() -> Value {
    json!({
        "routes": [
            {"method": "GET", "path": "/runtimes", "body": [
                {"id":"r1","root":"C:\\work","name":"demo","sessionPath":null}
            ]},
            {"method": "GET", "path": "/rt/r1/status", "body": {
                "label":"demo","running":false,"cwd":"C:\\work","modelRef":"deepseek"
            }},
            {"method": "GET", "path": "/rt/r1/events/replay", "body": {
                "frames":[],"complete":true,"watermark":1
            }},
            {"method": "GET", "path_prefix": "/rt/r1/history/page", "body": {
                "messages":[
                    {"role":"user","content":"hello","msgIndex":1,"createdAt":100},
                    {"role":"assistant","content":"answer","msgIndex":2,"workDurationMs":20}
                ],
                "nextCursor":null,
                "turnStartedAt":null
            }},
            {"method": "GET", "path": "/rt/r1/todos", "body": []},
            {"method": "GET", "path": "/rt/r1/subagents", "body": []}
        ],
        "sse": {
            "/rt/r1/events": [
                {
                    "before": [
                        {"id": 1, "data": {"kind": "stream_watermark", "seq": 1}},
                        {"id": 2, "data": {"kind": "text", "text": "one"}},
                        {"id": 3, "data": {"kind": "text", "text": "two"}},
                        {"id": 4, "data": {"kind": "text", "text": "three"}},
                        {"id": 6, "data": {"kind": "text", "text": "gap"}}
                    ],
                    "hold": false
                },
                {
                    "before": [{"id": 2, "data": {"kind": "text", "text": "after"}}],
                    "hold": true
                }
            ]
        }
    })
}

#[test]
fn sequence_gap_rebuilds_session_and_reopens_stream() {
    let host = FakeHost::scripted(gap_fixture());
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    process.send(&json!({
        "jsonrpc":"2.0","id":"r2","method":"session.attach","params":{"session":"r1"}
    }));
    let _ = process.read_id("r2");

    let mut max_seq = 0;
    loop {
        let event = process.read_event();
        if let Some(seq) = event["params"]["seq"].as_u64() {
            max_seq = max_seq.max(seq);
        }
        if event["params"]["event"]["kind"] == "notice"
            && event["params"]["event"]["code"] == "stream_rebuilt"
        {
            break;
        }
    }
    // 重建要重新翻历史并重连 SSE：两条都要真的发生
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let sse = host.count_prefix("GET /rt/r1/events") - host.count("GET /rt/r1/events/replay");
        if sse >= 2 && host.count_prefix("GET /rt/r1/history/page") >= 2 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let sse = host.count_prefix("GET /rt/r1/events") - host.count("GET /rt/r1/events/replay");
    assert!(sse >= 2, "sse connections: {sse}");
    assert!(host.count_prefix("GET /rt/r1/history/page") >= 2);

    let live = process.read_event();
    let seq = live["params"]["seq"].as_u64().expect("live event seq");
    assert!(
        seq > max_seq,
        "rebuild must keep the live seq, got {seq} after {max_seq}"
    );

    process.send(&json!({"jsonrpc":"2.0","id":"r3","method":"shutdown","params":{}}));
    let _ = process.read_id("r3");
    assert!(process.wait().success());
}

#[test]
fn flow_pause_and_resume_keep_live_events_deliverable() {
    let host = FakeHost::start(
        json!([{
            "id":"r1","root":"C:\\work","name":"demo","sessionPath":null
        }]),
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
    );
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    process.send(&json!({
        "jsonrpc":"2.0","id":"r2","method":"session.attach","params":{"session":"r1"}
    }));
    let _ = process.read_id("r2");
    process.send(&json!({
        "jsonrpc":"2.0","id":"r3","method":"flow.pause","params":{"session":"r1"}
    }));
    assert_eq!(process.read_id("r3")["result"], Value::Null);
    process.send(&json!({
        "jsonrpc":"2.0","id":"r4","method":"prompt",
        "params":{"session":"r1","text":"live prompt","delivery":"steer"}
    }));
    let _ = process.read_id("r4");
    process.send(&json!({
        "jsonrpc":"2.0","id":"r5","method":"flow.resume","params":{"session":"r1"}
    }));
    assert_eq!(process.read_id("r5")["result"], Value::Null);
    let mut events = Vec::new();
    loop {
        let event = process.read_event();
        let kind = event["params"]["event"]["kind"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        events.push(event);
        assert!(events.len() < 20, "turn did not finish");
        if kind == "turn_completed" {
            break;
        }
    }
    let core = events
        .iter()
        .filter(|event| {
            !matches!(
                event["params"]["event"]["kind"].as_str(),
                Some("session_updated" | "status_fields")
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(core[0]["params"]["event"]["kind"], "turn_started");
    assert_eq!(core[1]["params"]["event"]["kind"], "user_message");
    assert_eq!(core[1]["params"]["event"]["text"], "live prompt");
    assert_eq!(core[2]["params"]["event"]["kind"], "content_delta");
    assert_eq!(core[2]["params"]["event"]["block"]["text"], "hello");
    assert_eq!(core[3]["params"]["event"]["kind"], "turn_completed");
    process.send(&json!({"jsonrpc":"2.0","id":"r6","method":"shutdown","params":{}}));
    let _ = process.read_id("r6");
    assert!(process.wait().success());
}
