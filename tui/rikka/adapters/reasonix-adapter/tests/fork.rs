mod common;

use common::{AdapterProcess, FakeHost};
use serde_json::{Value, json};

const BRANCH_PATH: &str = "C:\\work\\branch.jsonl";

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

fn source_runtime() -> Value {
    json!({"id":"r1","root":"C:\\work","name":"demo","sessionPath":null})
}

fn branch_runtime() -> Value {
    json!({
        "id":"r2","root":"C:\\work","name":"demo · fork","sessionPath":BRANCH_PATH
    })
}

fn runtimes(branch: bool) -> Value {
    if branch {
        json!([source_runtime(), branch_runtime()])
    } else {
        json!([source_runtime()])
    }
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

fn routes(status: Value, runtimes: Value, extra: Vec<Value>) -> Value {
    let mut routes = vec![
        json!({"method":"GET","path":"/runtimes","body":runtimes}),
        json!({"method":"GET","path":"/rt/r1/status","body":status}),
        json!({"method":"GET","path":"/rt/r1/events/replay","body":{
            "frames":[],"complete":true,"watermark":1
        }}),
        json!({"method":"GET","path_prefix":"/rt/r1/history/page","body":history()}),
        json!({"method":"GET","path":"/rt/r1/todos","body":[]}),
        json!({"method":"GET","path":"/rt/r1/subagents","body":[]}),
        json!({"method":"GET","path":"/rt/r1/checkpoints","body":checkpoints()}),
    ];
    routes.extend(extra);
    Value::Array(routes)
}

fn fixture(status: Value, runtimes: Value, extra: Vec<Value>, branch_sse: bool) -> Value {
    let sse = if branch_sse {
        json!({
            "/rt/r1/events": [{"before": [], "hold": true}],
            "/rt/r2/events": [{"before": [], "hold": true}]
        })
    } else {
        json!({"/rt/r1/events": [{"before": [], "hold": true}]})
    };
    json!({"routes": routes(status, runtimes, extra), "sse": sse})
}

fn branch_success_route() -> Value {
    json!({
        "method":"POST","path":"/rt/r1/branch/at",
        "expect":{"turn":2,"name":"demo · fork"},
        "body":{"path":BRANCH_PATH}
    })
}

fn branch_support_routes() -> Vec<Value> {
    vec![
        json!({
            "method":"POST","path":"/runtimes",
            "expect":{"root":"C:\\work","sessionPath":BRANCH_PATH},
            "body":branch_runtime()
        }),
        json!({
            "method":"GET","path":"/rt/r2/status",
            "body":{"label":"demo · fork","running":false,"cwd":"C:\\work"}
        }),
        json!({"method":"GET","path":"/rt/r2/events/replay","body":{
            "frames":[],"complete":true,"watermark":0
        }}),
        json!({"method":"GET","path_prefix":"/rt/r2/history/page","body":history()}),
        json!({"method":"GET","path":"/rt/r2/todos","body":[]}),
        json!({"method":"GET","path":"/rt/r2/subagents","body":[]}),
    ]
}

fn attach(process: &mut AdapterProcess, id: &str, session: &str) -> Value {
    process.send(&json!({
        "jsonrpc":"2.0","id":id,"method":"session.attach","params":{"session":session}
    }));
    process.read_id(id)
}

fn fork(process: &mut AdapterProcess, id: &str, session: &str, at: &str) -> Value {
    process.send(&json!({
        "jsonrpc":"2.0","id":id,"method":"session.fork","params":{"session":session,"at":at}
    }));
    process.read_id(id)
}

fn finish(mut process: AdapterProcess) {
    process.send(&json!({"jsonrpc":"2.0","id":"done","method":"shutdown","params":{}}));
    let _ = process.read_id("done");
    assert!(process.wait().success());
}

#[test]
fn fork_copies_the_conversation_and_the_new_path_can_be_attached() {
    let mut extra = branch_support_routes();
    extra.push(branch_success_route());
    let host = FakeHost::scripted(fixture(
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
        runtimes(true),
        extra,
        true,
    ));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    attach(&mut process, "r2", "r1");

    let reply = fork(&mut process, "r3", "r1", "turn:3");
    let session = &reply["result"]["session"];
    assert_eq!(session["id"], BRANCH_PATH, "{reply}");
    assert_eq!(session["title"], "demo · fork", "{reply}");
    assert_eq!(session["cwd"], "C:\\work", "{reply}");
    assert_eq!(session["status"], "idle", "{reply}");
    assert_eq!(host.count("POST /rt/r1/branch/at"), 1);
    assert_eq!(host.count("POST /runtimes"), 0);

    let page = attach(&mut process, "r4", BRANCH_PATH);
    assert_eq!(page["result"]["session"]["id"], BRANCH_PATH, "{page}");
    assert_eq!(page["result"]["session"]["title"], "demo · fork", "{page}");
    assert_eq!(page["result"]["session"]["cwd"], "C:\\work", "{page}");
    assert_eq!(host.count("POST /runtimes"), 1);
    assert_eq!(host.count("GET /rt/r2/status"), 1);
    finish(process);
}

#[test]
fn fork_allows_an_earlier_finished_turn_while_the_session_runs() {
    let mut extra = branch_support_routes();
    extra.push(branch_success_route());
    let host = FakeHost::scripted(fixture(
        json!({"label":"demo","running":true,"cwd":"C:\\work"}),
        runtimes(false),
        extra,
        false,
    ));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    attach(&mut process, "r2", "r1");

    let reply = fork(&mut process, "r3", "r1", "turn:3");
    assert_eq!(reply["result"]["session"]["id"], BRANCH_PATH, "{reply}");
    assert_eq!(host.count("POST /rt/r1/branch/at"), 1);
    finish(process);
}

#[test]
fn fork_reports_a_running_turn_as_a_business_error() {
    let extra = vec![json!({
        "method":"POST","path":"/rt/r1/branch/at",
        "expect":{"turn":2,"name":"demo · fork"},
        "status":409,
        "body":{"code":"conversation_branch.turn_running","error":"turn 2 is still running"}
    })];
    let host = FakeHost::scripted(fixture(
        json!({"label":"demo","running":true,"cwd":"C:\\work"}),
        runtimes(false),
        extra,
        false,
    ));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    attach(&mut process, "r2", "r1");

    let reply = fork(&mut process, "r3", "r1", "turn:3");
    assert_eq!(reply["error"]["code"], -32000, "{reply}");
    assert_eq!(
        reply["error"]["message"], "turn 2 is still running",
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
    assert_eq!(host.count("POST /runtimes"), 0);
    finish(process);
}

#[test]
fn fork_refuses_unknown_and_checkpoint_less_turns_without_calling_the_host() {
    let host = FakeHost::scripted(fixture(
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
        runtimes(false),
        vec![],
        false,
    ));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    attach(&mut process, "r2", "r1");

    let reply = fork(&mut process, "r3", "r1", "turn:live:1");
    assert_eq!(reply["error"]["code"], -32000, "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("unknown turn"),
        "{reply}"
    );

    let reply = fork(&mut process, "r4", "r1", "turn:99");
    assert_eq!(reply["error"]["code"], -32000, "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no checkpoint"),
        "{reply}"
    );
    assert_eq!(host.count("POST /rt/r1/branch/at"), 0);
    finish(process);
}

#[test]
fn fork_reports_when_the_host_has_no_branch_for_this_session() {
    let extra = vec![json!({
        "method":"POST","path":"/rt/r1/branch/at",
        "expect":{"turn":2,"name":"demo · fork"},
        "status":409,
        "body":{
            "code":"conversation_branch.unavailable",
            "error":"this conversation cannot be branched"
        }
    })];
    let host = FakeHost::scripted(fixture(
        json!({"label":"demo","running":false,"cwd":"C:\\work"}),
        runtimes(false),
        extra,
        false,
    ));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    attach(&mut process, "r2", "r1");

    let reply = fork(&mut process, "r3", "r1", "turn:3");
    assert_eq!(reply["error"]["code"], -32000, "{reply}");
    assert_eq!(
        reply["error"]["message"], "this conversation cannot be branched",
        "{reply}"
    );
    assert_eq!(
        reply["error"]["data"]["error"]["retryable"], false,
        "{reply}"
    );
    assert_eq!(host.count("POST /runtimes"), 0);
    finish(process);
}
