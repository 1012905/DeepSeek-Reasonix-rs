mod common;

use common::{AdapterProcess, FakeHost};
use serde_json::{Value, json};

fn initialize() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": "r1",
        "method": "initialize",
        "params": {
            "protocol": { "major": 2, "minor": 0 },
            "client": { "name": "adapter-test", "version": "0" },
            "limits": {
                "max_inflight_events_per_session": 128,
                "max_blob_bytes": 33554432
            }
        }
    })
}

fn runtimes() -> Value {
    json!([{"id":"r1","root":"C:\\work","name":"demo","sessionPath":null}])
}

fn history() -> Value {
    json!({
        "messages": [
            {"role":"user","content":"first","msgIndex":1,"createdAt":100},
            {"role":"assistant","content":"one","msgIndex":2,"workDurationMs":20},
            {"role":"user","content":"second","msgIndex":3,"createdAt":200},
            {"role":"assistant","content":"two","msgIndex":4,"workDurationMs":20},
            {"role":"user","content":"third","msgIndex":5,"createdAt":300},
            {"role":"assistant","content":"three","msgIndex":6,"workDurationMs":20}
        ],
        "nextCursor": null,
        "turnStartedAt": null
    })
}

/// 三回合的检查点，`msgIndex` 与历史里的用户消息下标一致
fn checkpoints() -> Value {
    json!([
        {"turn":1,"prompt":"first","files":0,"msgIndex":1,"forkCopied":false},
        {"turn":2,"prompt":"second","files":0,"msgIndex":3,"forkCopied":false},
        {"turn":3,"prompt":"third","files":0,"msgIndex":5,"forkCopied":false}
    ])
}

fn routes(status: Value, history: Value, checkpoints: Value, rewind: Vec<Value>) -> Value {
    let mut routes = vec![
        json!({"method":"GET","path":"/runtimes","body":runtimes()}),
        json!({"method":"GET","path":"/rt/r1/status","body":status}),
        json!({"method":"GET","path":"/rt/r1/events/replay","body":{
            "frames":[],"complete":true,"watermark":1
        }}),
        json!({"method":"GET","path_prefix":"/rt/r1/history/page","body":history}),
        json!({"method":"GET","path":"/rt/r1/todos","body":[
            {"content":"first","status":"completed"}
        ]}),
        json!({"method":"GET","path":"/rt/r1/subagents","body":[]}),
        json!({"method":"GET","path":"/rt/r1/checkpoints","body":checkpoints}),
    ];
    routes.extend(rewind);
    Value::Array(routes)
}

fn fixture(status: Value, history: Value, checkpoints: Value, rewind: Vec<Value>) -> Value {
    json!({
        "routes": routes(status, history, checkpoints, rewind),
        "sse": {"/rt/r1/events": [{"before": [], "hold": true}]}
    })
}

fn attach(process: &mut AdapterProcess, id: &str) -> Value {
    process.send(&json!({
        "jsonrpc":"2.0","id":id,"method":"session.attach","params":{"session":"r1"}
    }));
    process.read_id(id)
}

fn rewind(process: &mut AdapterProcess, id: &str, at: &str) -> Value {
    process.send(&json!({
        "jsonrpc":"2.0","id":id,"method":"session.rewind","params":{"session":"r1","at":at}
    }));
    process.read_id(id)
}

fn read_event(process: &mut AdapterProcess) -> (String, Value) {
    let event = process.read_event();
    let event = event["params"]["event"].clone();
    (event["kind"].as_str().unwrap_or_default().to_owned(), event)
}

fn finish(mut process: AdapterProcess) {
    process.send(&json!({"jsonrpc":"2.0","id":"done","method":"shutdown","params":{}}));
    let _ = process.read_id("done");
    assert!(process.wait().success());
}

#[test]
fn rewind_truncates_the_projection_and_skips_removed_turns_on_reattach() {
    let host = FakeHost::scripted(fixture(
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
        history(),
        checkpoints(),
        vec![
            json!({
                "method":"POST","path":"/rt/r1/rewind/prepare",
                "expect":{"turn":2,"scope":"conversation"},
                "body":{"planId":"plan-1","turn":2,"scope":"conversation",
                        "canFiles":false,"canConversation":true,"requiresConfirmation":false}
            }),
            json!({
                "method":"POST","path":"/rt/r1/rewind/commit",
                "expect":{"planId":"plan-1"},
                "body":{"ok":true,"conversationOk":true,"undoAvailable":true}
            }),
        ],
    ));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    attach(&mut process, "r2");

    let reply = rewind(&mut process, "r3", "turn:3");
    assert_eq!(reply["result"], Value::Null, "{reply}");
    assert_eq!(host.count("GET /rt/r1/checkpoints"), 1);
    assert_eq!(host.count("POST /rt/r1/rewind/prepare"), 1);
    assert_eq!(host.count("POST /rt/r1/rewind/commit"), 1);

    let mut kinds = Vec::new();
    loop {
        let (kind, event) = read_event(&mut process);
        if kind == "session_updated" {
            assert_eq!(event["meta"]["status"], "idle", "{event}");
        }
        kinds.push(kind.clone());
        if kind == "session_rewound" {
            assert_eq!(event["at"], "turn:3", "{event}");
            break;
        }
        assert!(kinds.len() < 10, "rewind never finished: {kinds:?}");
    }
    assert_eq!(
        kinds,
        vec![
            "todos",
            "subagents",
            "status_fields",
            "session_updated",
            "session_rewound",
        ]
    );

    let page = attach(&mut process, "r4");
    let events = page["result"]["events"].as_array().expect("events");
    assert!(
        events
            .iter()
            .any(|event| event["event"]["turn"].as_str() == Some("turn:1")),
        "{page}"
    );
    assert!(
        !events.iter().any(|event| {
            event["event"]["turn"]
                .as_str()
                .is_some_and(|turn| turn == "turn:3" || turn == "turn:5")
        }),
        "{page}"
    );
    finish(process);
}

#[test]
fn rewind_refuses_a_running_session_without_talking_to_the_host() {
    let host = FakeHost::scripted(fixture(
        json!({"label":"demo","running":true,"cwd":"C:\\work"}),
        json!({"messages":[],"nextCursor":null,"turnStartedAt":null}),
        json!([]),
        vec![],
    ));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    attach(&mut process, "r2");

    let reply = rewind(&mut process, "r3", "turn:1");
    assert_eq!(reply["error"]["code"], -32000, "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("running"),
        "{reply}"
    );
    assert_eq!(host.count("POST /rt/r1/rewind/prepare"), 0);
    finish(process);
}

#[test]
fn rewind_refuses_unknown_and_checkpoint_less_turns() {
    let host = FakeHost::scripted(fixture(
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
        json!({
            "messages":[
                {"role":"user","content":"first","msgIndex":1,"createdAt":100}
            ],
            "nextCursor":null,
            "turnStartedAt":null
        }),
        json!([{"turn":1,"prompt":"first","files":0,"msgIndex":1,"forkCopied":false}]),
        vec![],
    ));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    attach(&mut process, "r2");

    let reply = rewind(&mut process, "r3", "turn:99");
    assert_eq!(reply["error"]["code"], -32000, "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no checkpoint"),
        "{reply}"
    );

    let reply = rewind(&mut process, "r4", "turn:live:1");
    assert_eq!(reply["error"]["code"], -32000, "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("unknown turn"),
        "{reply}"
    );
    assert_eq!(host.count("POST /rt/r1/rewind/prepare"), 0);
    finish(process);
}

#[test]
fn rewind_refuses_when_the_host_disables_conversation_rewind() {
    let host = FakeHost::scripted(fixture(
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
        json!({
            "messages":[
                {"role":"user","content":"first","msgIndex":1,"createdAt":100}
            ],
            "nextCursor":null,
            "turnStartedAt":null
        }),
        json!([{"turn":1,"prompt":"first","files":0,"msgIndex":1,"forkCopied":false}]),
        vec![json!({
            "method":"POST","path":"/rt/r1/rewind/prepare",
            "body":{"planId":"plan-1","turn":1,"canConversation":false,
                    "disabledReason":"conversation rewind unavailable (resumed session)"}
        })],
    ));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    attach(&mut process, "r2");

    let reply = rewind(&mut process, "r3", "turn:1");
    assert_eq!(reply["error"]["code"], -32000, "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("resumed session"),
        "{reply}"
    );
    assert_eq!(host.count("POST /rt/r1/rewind/commit"), 0);
    finish(process);
}

#[test]
fn host_refusals_surface_as_business_errors() {
    let host = FakeHost::scripted(fixture(
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
        json!({
            "messages":[
                {"role":"user","content":"first","msgIndex":1,"createdAt":100}
            ],
            "nextCursor":null,
            "turnStartedAt":null
        }),
        json!([{"turn":1,"prompt":"first","files":0,"msgIndex":1,"forkCopied":false}]),
        vec![json!({
            "method":"POST","path":"/rt/r1/rewind/prepare","status":500,
            "text":"cannot rewind while a turn is running"
        })],
    ));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    attach(&mut process, "r2");

    let reply = rewind(&mut process, "r3", "turn:1");
    assert_eq!(reply["error"]["code"], -32000, "{reply}");
    assert_eq!(
        reply["error"]["message"], "cannot rewind while a turn is running",
        "{reply}"
    );
    assert_eq!(
        reply["error"]["data"]["error"]["code"], "protocol",
        "{reply}"
    );
    assert_eq!(
        reply["error"]["data"]["error"]["retryable"], false,
        "{reply}"
    );
    finish(process);
}
