mod common;

use common::{AdapterProcess, FakeHost, host_bin};
use serde_json::{Value, json};

fn initialize(major: u16) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": "r1",
        "method": "initialize",
        "params": {
            "protocol": { "major": major, "minor": 0 },
            "client": { "name": "adapter-test", "version": "0" },
            "limits": {
                "max_inflight_events_per_session": 128,
                "max_blob_bytes": 33554432
            }
        }
    })
}

#[test]
fn initialize_and_shutdown_over_stdio() {
    let host = FakeHost::start(json!([]), json!({}));
    let mut process = host.adapter();
    process.send(&initialize(2));
    let response = process.read();
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], "r1");
    assert_eq!(response["result"]["protocol"]["major"], 2);
    assert_eq!(response["result"]["adapter"]["id"], "reasonix");
    assert_eq!(
        response["result"]["limits"]["max_inflight_events_per_session"],
        64
    );
    assert_eq!(response["result"]["limits"]["max_blob_bytes"], 16777216);
    let capabilities = response["result"]["capabilities"]
        .as_array()
        .expect("capabilities is a flat array");
    for id in [
        "chat.stream",
        "chat.reasoning",
        "chat.tools",
        "prompt.send",
        "prompt.attachments",
        "prompt.delivery",
        "interaction.approvals",
        "interaction.permission",
        "interaction.questions",
        "models.list",
        "models.switch",
        "models.effort",
        "sessions.list",
        "sessions.create",
        "sessions.interrupt",
        "sessions.interrupt_keep_queue",
        "sessions.compact",
        "sessions.replay",
        "sessions.fork",
        "sessions.rewind",
        "sessions.park",
        "sessions.switch_running",
        "tasks.todos",
        "tasks.subagents",
        "status.fields",
        "status.usage",
        "events.timestamp",
    ] {
        assert!(
            capabilities.iter().any(|capability| capability == id),
            "missing capability {id}: {response}"
        );
    }
    assert!(
        !capabilities
            .iter()
            .any(|capability| capability == "chat.images"),
        "undeclared capability chat.images: {response}"
    );

    // host 拿到的 data 目录就是 --host-home 指的那个
    let expected_home = host.host_home().to_string_lossy().into_owned();
    assert_eq!(host.requests()[0], format!("home {expected_home}"));

    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "r2",
        "method": "shutdown",
        "params": {}
    }));
    let response = process.read();
    assert_eq!(response["id"], "r2");
    assert_eq!(response["result"], Value::Null);
    assert!(process.wait().success());
}

#[test]
fn session_list_maps_runtime_and_status() {
    let host = FakeHost::start(
        json!([{
            "id": "r1",
            "root": "C:\\work",
            "name": "fallback",
            "sessionPath": null
        }]),
        json!({
            "label": "demo",
            "running": true,
            "cwd": "C:\\work",
            "modelRef": "deepseek",
            "effort": "high"
        }),
    );
    let mut process = host.adapter();
    process.send(&initialize(2));
    let response = process.read();
    assert_eq!(response["id"], "r1");

    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "r2",
        "method": "session.list",
        "params": {}
    }));
    let response = process.read_id("r2");
    assert_eq!(response["result"]["sessions"][0]["id"], "r1");
    assert_eq!(response["result"]["sessions"][0]["title"], "demo");
    assert_eq!(response["result"]["sessions"][0]["status"], "working");
    assert_eq!(response["result"]["sessions"][0]["model"], "deepseek");
    assert_eq!(response["result"]["sessions"][0]["effort"], "high");

    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "r3",
        "method": "shutdown",
        "params": {}
    }));
    let _ = process.read_id("r3");
    assert!(process.wait().success());
}

#[test]
fn session_create_maps_new_runtime() {
    let host = FakeHost::start(
        json!([{
            "id": "r1",
            "root": "C:\\work",
            "name": "fallback",
            "sessionPath": null
        }]),
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
    );
    let mut process = host.adapter();
    process.send(&initialize(2));
    let _ = process.read_id("r1");
    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "r2",
        "method": "session.create",
        "params": {"cwd":"C:\\new","model":"deepseek"}
    }));
    let response = process.read_id("r2");
    assert_eq!(response["result"]["session"]["id"], "r2", "{response}");
    assert_eq!(response["result"]["session"]["title"], "new");
    assert_eq!(response["result"]["session"]["cwd"], "C:\\new");
    process.send(&json!({"jsonrpc":"2.0","id":"r3","method":"shutdown","params":{}}));
    let _ = process.read_id("r3");
    assert!(process.wait().success());
}

#[test]
fn attach_prompt_interrupt_and_live_events() {
    let host = FakeHost::start(
        json!([{
            "id": "r1",
            "root": "C:\\work",
            "name": "fallback",
            "sessionPath": null
        }]),
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
    );
    let mut process = host.adapter();
    process.send(&initialize(2));
    let _ = process.read_id("r1");

    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "r2",
        "method": "session.attach",
        "params": {"session":"r1"}
    }));
    let response = process.read_id("r2");
    assert_eq!(response["result"]["session"]["id"], "r1", "{response}");
    assert_eq!(
        response["result"]["events"][0]["event"]["kind"],
        "turn_started"
    );
    assert_eq!(
        response["result"]["events"][1]["event"]["kind"],
        "user_message"
    );
    let replay_kinds = response["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|event| event["event"]["kind"].as_str())
        .collect::<Vec<_>>();
    assert!(replay_kinds.contains(&"todos"));
    assert!(replay_kinds.contains(&"subagents"));
    assert!(replay_kinds.contains(&"status_fields"));

    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "r3",
        "method": "prompt",
        "params": {"session":"r1","text":"live prompt","delivery":"steer"}
    }));
    let response = process.read_id("r3");
    assert!(response["result"]["turn"].as_str().is_some());

    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "r4",
        "method": "session.interrupt",
        "params": {"session":"r1"}
    }));
    let response = process.read_id("r4");
    assert_eq!(response["result"], Value::Null);
    assert_eq!(
        host.count_prefix("DELETE /rt/r1/inbox/items/"),
        1,
        "default interrupt clears queued follow-ups"
    );

    let mut kinds = Vec::new();
    loop {
        let event = process.read_event();
        let kind = event["params"]["event"]["kind"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        kinds.push(kind.clone());
        assert!(kinds.len() < 20, "turn did not finish: {kinds:?}");
        if kind == "turn_completed" {
            break;
        }
    }
    assert_eq!(kinds.first().map(String::as_str), Some("session_updated"));
    let core = kinds
        .iter()
        .filter(|kind| *kind != "session_updated" && *kind != "status_fields")
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        core,
        vec![
            "turn_started",
            "user_message",
            "content_delta",
            "turn_completed"
        ]
    );

    process.send(&json!({"jsonrpc":"2.0","id":"r5","method":"shutdown","params":{}}));
    let _ = process.read_id("r5");
    assert!(process.wait().success());
}

#[test]
fn interrupt_can_keep_queued_items() {
    let host = FakeHost::start(
        json!([{
            "id": "r1",
            "root": "C:\\work",
            "name": "fallback",
            "sessionPath": null
        }]),
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
    );
    let mut process = host.adapter();
    process.send(&initialize(2));
    let _ = process.read_id("r1");

    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "r2",
        "method": "session.attach",
        "params": {"session":"r1"}
    }));
    let _ = process.read_id("r2");

    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "r3",
        "method": "session.interrupt",
        "params": {"session":"r1","keep_queue":true}
    }));
    let response = process.read_id("r3");
    assert_eq!(response["result"], Value::Null);
    assert_eq!(
        host.count_prefix("GET /rt/r1/inbox"),
        0,
        "keep_queue 不查队列"
    );
    assert_eq!(
        host.count_prefix("DELETE /rt/r1/inbox/items/"),
        0,
        "keep_queue 不删排队项"
    );

    process.send(&json!({"jsonrpc":"2.0","id":"r4","method":"shutdown","params":{}}));
    let _ = process.read_id("r4");
    assert!(process.wait().success());
}

#[test]
fn model_effort_and_compact_commands() {
    let host = FakeHost::start(
        json!([{
            "id": "r1",
            "root": "C:\\work",
            "name": "fallback",
            "sessionPath": null
        }]),
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
    );
    let mut process = host.adapter();
    process.send(&initialize(2));
    let _ = process.read_id("r1");

    process.send(&json!({"jsonrpc":"2.0","id":"r2","method":"models.list","params":{}}));
    let response = process.read_id("r2");
    assert_eq!(
        response["result"]["models"][0]["id"],
        "deepseek/deepseek-flash"
    );
    assert_eq!(response["result"]["models"][0]["efforts"][0], "default");
    assert_eq!(response["result"]["models"][0]["efforts"][1], "low");

    process.send(&json!({
        "jsonrpc":"2.0","id":"r3","method":"model.set",
        "params":{"session":"r1","model":"deepseek/deepseek-flash"}
    }));
    assert_eq!(process.read_id("r3")["result"], Value::Null);

    process.send(&json!({
        "jsonrpc":"2.0","id":"r4","method":"effort.set",
        "params":{"session":"r1","effort":"high"}
    }));
    assert_eq!(process.read_id("r4")["result"], Value::Null);

    process.send(&json!({
        "jsonrpc":"2.0","id":"r5","method":"session.compact",
        "params":{"session":"r1","delivery":"steer"}
    }));
    assert_eq!(process.read_id("r5")["result"], Value::Null);

    process.send(&json!({"jsonrpc":"2.0","id":"r6","method":"shutdown","params":{}}));
    assert_eq!(process.read_id("r6")["result"], Value::Null);
    assert!(process.wait().success());
}

#[test]
fn permission_mode_is_mapped_and_settable() {
    let host = FakeHost::start(
        json!([{
            "id": "r1",
            "root": "C:\\work",
            "name": "demo",
            "sessionPath": null
        }]),
        json!({
            "label": "demo",
            "running": false,
            "cwd": "C:\\work",
            "toolApprovalMode": "ask"
        }),
    );
    let mut process = host.adapter();
    process.send(&initialize(2));
    let _ = process.read_id("r1");

    process.send(&json!({"jsonrpc":"2.0","id":"r2","method":"session.list","params":{}}));
    let response = process.read_id("r2");
    let permission = &response["result"]["sessions"][0]["permission"];
    assert_eq!(permission["mode"], "ask");
    let ids: Vec<&str> = permission["modes"]
        .as_array()
        .expect("permission modes")
        .iter()
        .map(|mode| mode["id"].as_str().expect("mode id"))
        .collect();
    assert_eq!(ids, ["readOnly", "dontAsk", "ask", "auto", "yolo"]);

    process.send(&json!({
        "jsonrpc":"2.0","id":"r3","method":"permission.set",
        "params":{"session":"r1","mode":"yolo"}
    }));
    assert_eq!(process.read_id("r3")["result"], Value::Null);
    assert_eq!(
        host.count("POST /rt/r1/tool-approval-mode"),
        1,
        "requests: {:?}",
        host.requests()
    );

    process.send(&json!({"jsonrpc":"2.0","id":"r4","method":"shutdown","params":{}}));
    assert_eq!(process.read_id("r4")["result"], Value::Null);
    assert!(process.wait().success());
}

#[test]
fn undeclared_capability_methods_are_rejected_with_capability_unavailable() {
    let host = FakeHost::start(
        json!([{
            "id":"r1","root":"C:\\work","name":"demo","sessionPath":null
        }]),
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
    );
    let mut process = host.adapter();
    process.send(&initialize(2));
    let _ = process.read_id("r1");

    for (index, (method, params)) in [
        ("session.rename", json!({"session":"r1","title":"new"})),
        ("session.delete", json!({"session":"r1"})),
        ("agents.list", json!({})),
        ("agent.set", json!({"session":"r1","agent":"plan"})),
        ("commands.list", json!({"session":"r1"})),
        ("command.invoke", json!({"session":"r1","command":"test"})),
        ("files.complete", json!({"session":"r1","query":"src"})),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("u{index}");
        process.send(&json!({
            "jsonrpc":"2.0","id":id,"method":method,"params":params
        }));
        let response = process.read_id(&id);
        assert_eq!(
            response["error"]["code"], -32011,
            "{method} should be refused: {response}"
        );
        assert_eq!(response["error"]["data"]["error"]["code"], "protocol");
        assert!(
            response["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("is not advertised"),
            "{method}: {response}"
        );
    }

    process.send(&json!({"jsonrpc":"2.0","id":"done","method":"shutdown","params":{}}));
    let _ = process.read_id("done");
    assert!(process.wait().success());
}

#[test]
fn attach_rejects_invalid_cursor_and_limit() {
    let host = FakeHost::start(
        json!([{
            "id":"r1","root":"C:\\work","name":"demo","sessionPath":null
        }]),
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
    );
    let mut process = host.adapter();
    process.send(&initialize(2));
    let _ = process.read_id("r1");

    process.send(&json!({
        "jsonrpc":"2.0","id":"a1","method":"session.attach",
        "params":{"session":"r1","limit":0}
    }));
    let response = process.read_id("a1");
    assert_eq!(response["error"]["code"], -32000, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("limit")
    );

    process.send(&json!({
        "jsonrpc":"2.0","id":"a2","method":"session.attach",
        "params":{"session":"r1","cursor":"not-a-cursor"}
    }));
    let response = process.read_id("a2");
    assert_eq!(response["error"]["code"], -32000, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("invalid cursor")
    );

    process.send(&json!({"jsonrpc":"2.0","id":"done","method":"shutdown","params":{}}));
    let _ = process.read_id("done");
    assert!(process.wait().success());
}

#[test]
fn dismiss_rejects_an_approval_and_restores_status() {
    let host = FakeHost::scripted(json!({
        "routes": [
            {"method":"GET","path":"/runtimes","body":[
                {"id":"r1","root":"C:\\work","name":"demo","sessionPath":null}
            ]},
            {"method":"GET","path":"/rt/r1/status","body":{
                "label":"demo","running":true,"cwd":"C:\\work"
            }},
            {"method":"GET","path":"/rt/r1/events/replay","body":{
                "frames":[],"complete":true,"watermark":1
            }},
            {"method":"GET","path_prefix":"/rt/r1/history/page","body":{
                "messages":[],"nextCursor":null,"turnStartedAt":null
            }},
            {"method":"GET","path":"/rt/r1/todos","body":[]},
            {"method":"GET","path":"/rt/r1/subagents","body":[]},
            {"method":"POST","path":"/rt/r1/approve","status":204}
        ],
        "sse": {
            "/rt/r1/events": [{
                "before": [{
                    "id": 1,
                    "data": {
                        "kind": "approval_request",
                        "approval": {
                            "id": "approval-1",
                            "tool": "write_file",
                            "subject": "C:\\work\\a.rs",
                            "reason": "apply patch"
                        }
                    }
                }],
                "hold": true
            }]
        }
    }));
    let mut process = host.adapter();
    process.send(&initialize(2));
    let _ = process.read_id("r1");
    process.send(&json!({
        "jsonrpc":"2.0","id":"r2","method":"session.attach","params":{"session":"r1"}
    }));
    let _ = process.read_id("r2");

    let mut kinds = Vec::new();
    loop {
        let event = process.read_event();
        let kind = event["params"]["event"]["kind"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        kinds.push(kind.clone());
        if kind == "request" {
            assert_eq!(event["params"]["event"]["request"]["id"], "approval-1");
            break;
        }
        assert!(kinds.len() < 10, "approval never arrived: {kinds:?}");
    }
    assert_eq!(kinds.first().map(String::as_str), Some("session_updated"));
    assert_eq!(kinds, vec!["session_updated", "request"]);

    process.send(&json!({
        "jsonrpc":"2.0","id":"d1","method":"ui.dismiss",
        "params":{"session":"r1","request":"approval-1"}
    }));
    assert_eq!(process.read_id("d1")["result"], Value::Null);

    let mut resolved = None;
    let mut status = None;
    loop {
        let event = process.read_event();
        let kind = event["params"]["event"]["kind"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        match kind.as_str() {
            "request_resolved" => {
                assert_eq!(event["params"]["event"]["value"], "deny");
                resolved = Some(true);
            }
            "session_updated" => {
                status = Some(event["params"]["event"]["meta"]["status"].clone());
            }
            other => panic!("unexpected event {other}"),
        }
        if resolved.is_some() && status.is_some() {
            break;
        }
    }
    assert_eq!(status, Some(json!("idle")));

    process.send(&json!({"jsonrpc":"2.0","id":"done","method":"shutdown","params":{}}));
    let _ = process.read_id("done");
    assert!(process.wait().success());
}

#[test]
fn incompatible_major_returns_error_and_exits_one() {
    let mut process = AdapterProcess::spawn(&["--host-bin".into(), host_bin().into()]);
    process.send(&initialize(1));
    let response = process.read();
    assert_eq!(response["error"]["code"], -32010);
    assert_eq!(response["error"]["data"]["peer"]["major"], 1);
    assert_eq!(response["error"]["data"]["local"]["major"], 2);
    assert_eq!(process.wait().code(), Some(1));
}

#[test]
fn parse_error_uses_null_id_and_unknown_method_is_typed() {
    let mut process = AdapterProcess::spawn(&["--host-bin".into(), host_bin().into()]);
    process.send_raw("not-json");
    let response = process.read();
    assert_eq!(response["id"], Value::Null);
    assert_eq!(response["error"]["code"], -32700);

    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "r1",
        "method": "missing",
        "params": {}
    }));
    let response = process.read();
    assert_eq!(response["error"]["code"], -32601);
}

#[test]
fn a_missing_host_binary_is_refused_without_touching_a_host() {
    let mut process = AdapterProcess::spawn(&[
        "--no-gui-hook".into(),
        "--host-bin".into(),
        "Z:/no/such/host.exe".into(),
    ]);
    process.send(&initialize(2));
    let response = process.read();
    assert_eq!(response["error"]["code"], -32000);
    assert_eq!(response["error"]["data"]["error"]["code"], "internal");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("does not exist"),
        "{response}"
    );
}
