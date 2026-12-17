mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::FakeHost;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PNG: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
const REF: &str = "@C:\\attachments\\a.png";

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn initialize(max_blob_bytes: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": "init",
        "method": "initialize",
        "params": {
            "protocol": { "major": 2, "minor": 0 },
            "client": { "name": "adapter-test", "version": "0" },
            "limits": {
                "max_inflight_events_per_session": 128,
                "max_blob_bytes": max_blob_bytes
            }
        }
    })
}

fn base_fixture(extra_routes: Vec<Value>, sse: Value) -> Value {
    let mut routes = vec![
        json!({"method":"GET","path":"/runtimes","body":[
            {"id":"r1","root":"C:\\work","name":"demo","sessionPath":null}
        ]}),
        json!({"method":"GET","path":"/rt/r1/status","body":{
            "label":"demo","running":false,"cwd":"C:\\work","workspaceRoot":"C:\\work"
        }}),
        json!({"method":"GET","path":"/rt/r1/events/replay","body":{
            "frames":[],"complete":true,"watermark":1
        }}),
        json!({"method":"GET","path_prefix":"/rt/r1/history/page","body":{
            "messages":[],"nextCursor":null,"turnStartedAt":null
        }}),
        json!({"method":"GET","path":"/rt/r1/todos","body":[]}),
        json!({"method":"GET","path":"/rt/r1/subagents","body":[]}),
    ];
    routes.extend(extra_routes);
    json!({
        "routes": routes,
        "sse": {
            "/rt/r1/events": [{
                "before": [{"id": 1, "data": {"kind": "stream_watermark", "seq": 1}}],
                "wait_for_submit": true,
                "after": sse,
                "hold": true
            }]
        }
    })
}

fn attachment_params(offset: u64, bytes: &[u8]) -> Value {
    json!({
        "session": "r1",
        "blob": "up-1",
        "mime": "image/png",
        "size": PNG.len(),
        "sha256": sha256(PNG),
        "offset": offset,
        "bytes_b64": STANDARD.encode(bytes)
    })
}

const BRANCH_PATH: &str = "C:\\work\\branch.jsonl";

fn history_with_ref() -> Value {
    json!({
        "messages": [
            {"role":"user","content":format!("看图 {REF}"),"msgIndex":1,"createdAt":100},
            {"role":"assistant","content":"收到了","msgIndex":2,"workDurationMs":20}
        ],
        "nextCursor": null,
        "turnStartedAt": null
    })
}

fn fork_fixture() -> Value {
    let routes = vec![
        json!({"method":"GET","path":"/runtimes","body":[
            {"id":"r1","root":"C:\\work","name":"demo","sessionPath":null},
            {"id":"r2","root":"C:\\work","name":"demo · fork","sessionPath":BRANCH_PATH}
        ]}),
        json!({"method":"GET","path":"/rt/r1/status","body":{
            "label":"demo","running":false,"cwd":"C:\\work"
        }}),
        json!({"method":"GET","path":"/rt/r1/events/replay","body":{
            "frames":[],"complete":true,"watermark":1
        }}),
        json!({"method":"GET","path_prefix":"/rt/r1/history/page","body":history_with_ref()}),
        json!({"method":"GET","path":"/rt/r1/todos","body":[]}),
        json!({"method":"GET","path":"/rt/r1/subagents","body":[]}),
        json!({"method":"GET","path":"/rt/r1/checkpoints","body":[
            {"turn":1,"prompt":format!("看图 {REF}"),"files":1,"msgIndex":1,"forkCopied":false}
        ]}),
        json!({
            "method":"POST","path":"/rt/r1/branch/at",
            "expect":{"turn":1,"name":"demo · fork"},
            "body":{"path":BRANCH_PATH}
        }),
        json!({
            "method":"POST","path":"/runtimes",
            "expect":{"root":"C:\\work","sessionPath":BRANCH_PATH},
            "body":{"id":"r2","root":"C:\\work","name":"demo · fork","sessionPath":BRANCH_PATH}
        }),
        json!({"method":"GET","path":"/rt/r2/status","body":{
            "label":"demo · fork","running":false,"cwd":"C:\\work"
        }}),
        json!({"method":"GET","path":"/rt/r2/events/replay","body":{
            "frames":[],"complete":true,"watermark":0
        }}),
        json!({"method":"GET","path_prefix":"/rt/r2/history/page","body":history_with_ref()}),
        json!({"method":"GET","path":"/rt/r2/todos","body":[]}),
        json!({"method":"GET","path":"/rt/r2/subagents","body":[]}),
        json!({
            "method":"POST","path":"/attachments","status":200,
            "body":{"Path":"C:\\attachments\\a.png","Ref":REF},
            "expect":{"mime":"image/png","data":STANDARD.encode(PNG)}
        }),
        json!({
            "method":"POST","path":"/rt/r1/submit","status":202,
            "expect":{"input":format!("看图 {REF}")}
        }),
    ];
    json!({
        "routes": routes,
        "sse": {
            "/rt/r1/events": [{
                "before": [{"id": 1, "data": {"kind": "stream_watermark", "seq": 1}}],
                "wait_for_submit": true,
                "after": [
                    {"id": 2, "data": {"kind": "turn_started", "text": format!("看图 {REF}"), "msgIndex": 99}},
                    {"id": 3, "data": {"kind": "text", "text": "收到了"}},
                    {"id": 4, "data": {"kind": "turn_done", "workStartedAt": 100, "workDurationMs": 20}}
                ],
                "hold": true
            }],
            "/rt/r2/events": [{"before": [], "hold": true}]
        }
    })
}

#[test]
fn uploaded_attachments_reach_the_host_and_echo_back() {
    let host = FakeHost::scripted(base_fixture(
        vec![
            json!({
                "method": "POST", "path": "/attachments", "status": 200,
                "body": {"Path": "C:\\attachments\\a.png", "Ref": REF},
                "expect": {"mime": "image/png", "data": STANDARD.encode(PNG)}
            }),
            json!({
                "method": "POST", "path": "/rt/r1/submit", "status": 202,
                "expect": {"input": format!("看图 {REF}")}
            }),
        ],
        json!([
            {"id": 2, "data": {"kind": "turn_started", "text": format!("看图 {REF}"), "msgIndex": 99}},
            {"id": 3, "data": {"kind": "text", "text": "收到了"}},
            {"id": 4, "data": {"kind": "turn_done", "workStartedAt": 100, "workDurationMs": 20}}
        ]),
    ));
    let mut process = host.adapter();
    process.send(&initialize(16 * 1024 * 1024));
    let _ = process.read_id("init");
    process.send(&json!({
        "jsonrpc":"2.0","id":"a1","method":"session.attach","params":{"session":"r1"}
    }));
    let _ = process.read_id("a1");

    process.send(&json!({
        "jsonrpc":"2.0","id":"b1","method":"blob.put","params":attachment_params(0, PNG)
    }));
    assert_eq!(process.read_id("b1")["result"], json!({}));

    process.send(&json!({
        "jsonrpc":"2.0","id":"g1","method":"blob.get",
        "params":{"session":"r1","blob":"up-1","offset":0,"max_bytes":1024}
    }));
    let response = process.read_id("g1");
    assert_eq!(response["result"]["bytes_b64"], STANDARD.encode(PNG));
    assert!(response["result"].get("next_offset").is_none());

    let reference = json!({
        "id": "up-1",
        "mime": "image/png",
        "size": PNG.len(),
        "sha256": sha256(PNG),
    });
    process.send(&json!({
        "jsonrpc":"2.0","id":"p1","method":"prompt",
        "params":{"session":"r1","text":"看图","delivery":"steer","attachments":[reference]}
    }));
    let response = process.read_id("p1");
    assert!(response["result"]["turn"].as_str().is_some(), "{response}");

    let user = loop {
        let event = process.read_event();
        if event["params"]["event"]["kind"] == "user_message" {
            break event["params"]["event"].clone();
        }
    };
    assert_eq!(user["text"], "看图", "回显换回用户原话");
    assert_eq!(user["attachments"], json!([reference]), "回显带上引用");

    while process.read_event()["params"]["event"]["kind"] != "turn_completed" {}
    assert_eq!(host.count("POST /attachments"), 1);
    assert_eq!(host.count("POST /rt/r1/submit"), 1);

    process.send(&json!({"jsonrpc":"2.0","id":"done","method":"shutdown","params":{}}));
    let _ = process.read_id("done");
    assert!(process.wait().success());
}

#[test]
fn forked_history_restores_the_attachment_echo() {
    let host = FakeHost::scripted(fork_fixture());
    let mut process = host.adapter();
    process.send(&initialize(16 * 1024 * 1024));
    let _ = process.read_id("init");
    process.send(&json!({
        "jsonrpc":"2.0","id":"a1","method":"session.attach","params":{"session":"r1"}
    }));
    let _ = process.read_id("a1");

    process.send(&json!({
        "jsonrpc":"2.0","id":"b1","method":"blob.put","params":attachment_params(0, PNG)
    }));
    assert_eq!(process.read_id("b1")["result"], json!({}));

    let reference = json!({
        "id": "up-1",
        "mime": "image/png",
        "size": PNG.len(),
        "sha256": sha256(PNG),
    });
    process.send(&json!({
        "jsonrpc":"2.0","id":"p1","method":"prompt",
        "params":{"session":"r1","text":"看图","delivery":"steer","attachments":[reference]}
    }));
    let response = process.read_id("p1");
    assert!(response["result"]["turn"].as_str().is_some(), "{response}");
    while process.read_event()["params"]["event"]["kind"] != "turn_completed" {}

    process.send(&json!({
        "jsonrpc":"2.0","id":"f1","method":"session.fork",
        "params":{"session":"r1","at":"turn:1"}
    }));
    let reply = process.read_id("f1");
    assert_eq!(reply["result"]["session"]["id"], BRANCH_PATH, "{reply}");

    process.send(&json!({
        "jsonrpc":"2.0","id":"a2","method":"session.attach","params":{"session":BRANCH_PATH}
    }));
    let page = process.read_id("a2");
    let events = page["result"]["events"].as_array().expect("events");
    let user = events
        .iter()
        .find(|entry| entry["event"]["kind"] == "user_message")
        .expect("forked history has a user message");
    assert_eq!(user["event"]["text"], "看图", "分叉后的历史换回用户原话");
    assert_eq!(
        user["event"]["attachments"],
        json!([reference]),
        "分叉后的历史带回附件引用"
    );

    process.send(&json!({"jsonrpc":"2.0","id":"done","method":"shutdown","params":{}}));
    let _ = process.read_id("done");
    assert!(process.wait().success());
}

#[test]
fn a_prompt_without_an_uploaded_attachment_is_refused() {
    let host = FakeHost::scripted(base_fixture(vec![], json!([])));
    let mut process = host.adapter();
    process.send(&initialize(16 * 1024 * 1024));
    let _ = process.read_id("init");
    process.send(&json!({
        "jsonrpc":"2.0","id":"a1","method":"session.attach","params":{"session":"r1"}
    }));
    let _ = process.read_id("a1");

    process.send(&json!({
        "jsonrpc":"2.0","id":"p1","method":"prompt",
        "params":{
            "session":"r1","text":"看图","delivery":"steer",
            "attachments":[{
                "id":"up-x","mime":"image/png","size":PNG.len(),"sha256":sha256(PNG)
            }]
        }
    }));
    let response = process.read_id("p1");
    assert_eq!(response["error"]["code"], -32000, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("was not uploaded"),
        "{response}"
    );
    assert_eq!(host.count("POST /attachments"), 0);
    assert_eq!(host.count("POST /rt/r1/submit"), 0);

    process.send(&json!({"jsonrpc":"2.0","id":"done","method":"shutdown","params":{}}));
    let _ = process.read_id("done");
    assert!(process.wait().success());
}

#[test]
fn blob_put_rejects_bad_declarations_and_bytes() {
    let host = FakeHost::scripted(base_fixture(vec![], json!([])));
    let mut process = host.adapter();
    process.send(&initialize(16 * 1024 * 1024));
    let _ = process.read_id("init");
    process.send(&json!({
        "jsonrpc":"2.0","id":"a1","method":"session.attach","params":{"session":"r1"}
    }));
    let _ = process.read_id("a1");

    // 非图片 mime
    let mut text = attachment_params(0, PNG);
    text["mime"] = json!("text/plain");
    process.send(&json!({"jsonrpc":"2.0","id":"b1","method":"blob.put","params":text}));
    let response = process.read_id("b1");
    assert_eq!(response["error"]["code"], -32602, "{response}");

    // 超过协商上限（适配器自报 16 MiB）
    let mut oversized = attachment_params(0, &[]);
    oversized["size"] = json!(16 * 1024 * 1024 + 1);
    process.send(&json!({"jsonrpc":"2.0","id":"b2","method":"blob.put","params":oversized}));
    let response = process.read_id("b2");
    assert_eq!(response["error"]["code"], -32000, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("16777216-byte limit"),
        "{response}"
    );

    // 首块必须从 0 开始
    process.send(&json!({
        "jsonrpc":"2.0","id":"b3","method":"blob.put","params":attachment_params(4, &PNG[4..])
    }));
    let response = process.read_id("b3");
    assert_eq!(response["error"]["code"], -32602, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("must start at 0"),
        "{response}"
    );

    // sha 与字节不符：末块整份丢回
    let mut wrong = attachment_params(0, PNG);
    wrong["sha256"] = json!(sha256(b"other"));
    process.send(&json!({"jsonrpc":"2.0","id":"b4","method":"blob.put","params":wrong}));
    let response = process.read_id("b4");
    assert_eq!(response["error"]["code"], -32000, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("sha256"),
        "{response}"
    );

    process.send(&json!({"jsonrpc":"2.0","id":"done","method":"shutdown","params":{}}));
    let _ = process.read_id("done");
    assert!(process.wait().success());
}
