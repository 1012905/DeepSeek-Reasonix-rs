mod common;

use std::collections::BTreeMap;

use common::FakeHost;
use serde_json::{Value, json};

/// 持久会话在壳里的 id：内核树里的会话文件绝对路径
const SESSION_PATH: &str = "C:\\ws\\.reasonix\\sessions\\s1.jsonl";
/// 持久会话最近一次写入，unix 毫秒
const LAST_ACTIVE_MS: i64 = 1_720_000_000_000;

fn initialize() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": "i1",
        "method": "initialize",
        "params": {
            "protocol": { "major": 2, "minor": 0 },
            "client": { "name": "session-list-test", "version": "0" },
            "limits": {
                "max_inflight_events_per_session": 128,
                "max_blob_bytes": 33554432
            }
        }
    })
}

#[test]
fn session_list_merges_persisted_tree_and_live_runtimes() {
    let host = FakeHost::start_with_tree(
        json!([{
            "id": "r1",
            "root": "C:\\ws",
            "name": "pane-1",
            "sessionPath": null
        }]),
        json!({
            "label": "",
            "running": false,
            "workspaceRoot": "C:\\ws",
            "cwd": "C:\\Users\\r\\AppData\\Roaming\\reasonix\\sessions",
            "modelRef": "deepseek/vip",
            "effort": "high"
        }),
        json!([{
            "root": "C:\\ws",
            "name": "ws",
            "sessions": [
                {
                    "path": SESSION_PATH,
                    "workspaceRoot": "C:\\ws",
                    "name": "s1",
                    "title": "你会干嘛",
                    "lastActiveAt": LAST_ACTIVE_MS
                },
                {
                    "path": "C:\\ws\\.reasonix\\sessions\\s2.jsonl",
                    "workspaceRoot": "C:\\ws",
                    "name": "s2",
                    "title": "",
                    "runtimeId": "r1",
                    "lastActiveAt": LAST_ACTIVE_MS + 1_000
                }
            ]
        }]),
    );
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("i1");

    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "i2",
        "method": "session.list",
        "params": {}
    }));
    let response = process.read_id("i2");
    let sessions = response["result"]["sessions"]
        .as_array()
        .expect("session list")
        .iter()
        .map(|session| {
            (
                session["id"].as_str().expect("id").to_owned(),
                session.clone(),
            )
        })
        .collect::<BTreeMap<String, Value>>();

    // 持久会话（没有 runtime 开着）：路径当 id，树的标题与工作区
    assert_eq!(sessions.len(), 2, "{response}");
    let persisted = &sessions[SESSION_PATH];
    assert_eq!(persisted["title"], "你会干嘛");
    assert_eq!(persisted["cwd"], "C:\\ws");
    assert_eq!(persisted["status"], "idle");
    assert_eq!(persisted["updated_at_ms"], LAST_ACTIVE_MS as u64);

    // 树里已开着的会话也按持久路径出：runtime id 只在本次 host 进程内有效，
    // 换 host 后旧列表不能拿它当壳 id。标题/模型仍取 live runtime。
    let live = &sessions["C:\\ws\\.reasonix\\sessions\\s2.jsonl"];
    assert_eq!(live["title"], "pane-1");
    assert_eq!(live["cwd"], "C:\\ws");
    assert_eq!(live["model"], "deepseek/vip");

    process.send(&json!({"jsonrpc":"2.0","id":"i3","method":"shutdown","params":{}}));
    let _ = process.read_id("i3");
    assert!(process.wait().success());
}

#[test]
fn attach_by_session_path_opens_persisted_session() {
    let host = FakeHost::start_with_tree(
        json!([
            {"id": "r1", "root": "C:\\ws", "name": "pane-1", "sessionPath": null},
            // 内核对“按路径打开”返回的 runtime：POST /runtimes 固定返回 r2
            {"id": "r2", "root": "C:\\ws", "name": "opened", "sessionPath": null}
        ]),
        json!({
            "label": "",
            "running": false,
            "workspaceRoot": "C:\\ws",
            "cwd": "C:\\Users\\r\\AppData\\Roaming\\reasonix\\sessions"
        }),
        json!([{
            "root": "C:\\ws",
            "name": "ws",
            "sessions": [
                {"path": SESSION_PATH, "workspaceRoot": "C:\\ws", "name": "s1", "title": "你会干嘛", "lastActiveAt": LAST_ACTIVE_MS}
            ]
        }]),
    );
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("i1");

    // 先列表：resolve 用它记下的工作区根去开运行时
    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "i2",
        "method": "session.list",
        "params": {}
    }));
    let _ = process.read_id("i2");

    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "i3",
        "method": "session.attach",
        "params": {"session": SESSION_PATH}
    }));
    let response = process.read_id("i3");
    // 历史与活状态都来自 r2，但元信息仍以壳认识的路径 id 发布
    assert_eq!(
        response["result"]["session"]["id"], SESSION_PATH,
        "{response}"
    );
    assert_eq!(response["result"]["session"]["title"], "new");
    let kinds = response["result"]["events"]
        .as_array()
        .expect("attach events")
        .iter()
        .filter_map(|event| event["event"]["kind"].as_str())
        .collect::<Vec<_>>();
    assert!(kinds.contains(&"user_message"), "{kinds:?}");
    assert!(kinds.contains(&"todos"), "{kinds:?}");

    // 打开后的会话可以直接发话：prompt 走 resolve 命中的 r2
    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "i4",
        "method": "prompt",
        "params": {"session": SESSION_PATH, "text": "hi", "delivery": "steer"}
    }));
    let response = process.read_id("i4");
    assert!(response["result"]["turn"].as_str().is_some(), "{response}");

    process.send(&json!({"jsonrpc":"2.0","id":"i5","method":"shutdown","params":{}}));
    let _ = process.read_id("i5");
    assert!(process.wait().success());
}
