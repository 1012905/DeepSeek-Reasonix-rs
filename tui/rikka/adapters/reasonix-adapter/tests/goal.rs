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

fn attach(process: &mut AdapterProcess) -> Value {
    process.send(&json!({
        "jsonrpc": "2.0",
        "id": "r2",
        "method": "session.attach",
        "params": {"session": "r1"}
    }));
    process.read_id("r2")
}

fn goal_event(attach: &Value) -> Value {
    attach["result"]["events"]
        .as_array()
        .expect("attach events")
        .iter()
        .find(|event| event["event"]["kind"] == "goal")
        .expect("goal event")
        .clone()
}

fn fixture(status: Value, pause_changed: bool, goal_expect: Option<Value>) -> FakeHost {
    let runtimes = json!([{
        "id": "r1",
        "root": "C:\\work",
        "name": "fallback",
        "sessionPath": null
    }]);
    let mut routes = common::standard_routes(&runtimes, &status, &json!([]));
    let goal_route = match goal_expect {
        Some(expect) => json!({
            "method": "POST", "path": "/rt/r1/goal", "status": 204, "expect": expect
        }),
        None => json!({"method": "POST", "path": "/rt/r1/goal", "status": 204}),
    };
    routes.as_array_mut().expect("routes").extend([
        goal_route,
        json!({
            "method": "POST",
            "path": "/rt/r1/goal/pause",
            "body": {"changed": pause_changed, "status": "blocked", "goal": "收掉契约"}
        }),
        json!({
            "method": "POST",
            "path": "/rt/r1/goal/resume",
            "body": {"changed": true, "status": "running", "goal": "收掉契约"}
        }),
    ]);
    FakeHost::scripted(json!({
        "routes": routes,
        "alias": {"/rt/r2/": "/rt/r1/"},
        "sse": {
            "/rt/r1/events": [{"hold": true, "before": [], "after": []}]
        }
    }))
}

#[test]
fn attach_carries_the_host_goal_phase_and_ledger() {
    let host = fixture(
        json!({
            "label": "demo",
            "running": false,
            "cwd": "C:\\work",
            "goal": "收掉契约",
            "goalStatus": "blocked",
            "goalRuntime": {
                "tokensUsed": 12300,
                "workDurationMs": 252000,
                "stopCause": "manual"
            }
        }),
        true,
        None,
    );
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    let attach = attach(&mut process);
    let event = goal_event(&attach);
    let goal = &event["event"]["goal"];
    assert_eq!(goal["objective"], "收掉契约", "{event}");
    // 用户按过暂停：宿主记 blocked + manual，壳里是 paused
    assert_eq!(goal["phase"], "paused", "{event}");
    assert_eq!(goal["reason"], "paused by user", "{event}");
    assert_eq!(goal["progress"]["kind"], "budget", "{event}");
    assert_eq!(goal["progress"]["tokens_used"], 12300);
    assert_eq!(goal["progress"]["time_used_s"], 252);
}

#[test]
fn goal_controls_reach_the_host_routes() {
    let host = fixture(
        json!({"label": "demo", "running": false, "cwd": "C:\\work", "goal": "收掉契约"}),
        true,
        None,
    );
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    let _ = attach(&mut process);

    process.send(&json!({
        "jsonrpc": "2.0", "id": "g1", "method": "goal.pause",
        "params": {"session": "r1"}
    }));
    let response = process.read_id("g1");
    assert!(response["result"].is_null(), "{response}");
    assert_eq!(host.count("POST /rt/r1/goal/pause"), 1);

    process.send(&json!({
        "jsonrpc": "2.0", "id": "g2", "method": "goal.resume",
        "params": {"session": "r1"}
    }));
    let response = process.read_id("g2");
    assert!(response["result"].is_null(), "{response}");
    assert_eq!(host.count("POST /rt/r1/goal/resume"), 1);

    process.send(&json!({
        "jsonrpc": "2.0", "id": "g3", "method": "goal.clear",
        "params": {"session": "r1"}
    }));
    let response = process.read_id("g3");
    assert!(response["result"].is_null(), "{response}");
    assert_eq!(host.count("POST /rt/r1/goal"), 1);
}

#[test]
fn goal_set_sends_the_stripped_objective() {
    let host = fixture(
        json!({"label": "demo", "running": false, "cwd": "C:\\work"}),
        false,
        Some(json!({"goal": "收掉契约"})),
    );
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");

    // 成对引号只是输入习惯，不能进目标正文
    process.send(&json!({
        "jsonrpc": "2.0", "id": "g1", "method": "goal.set",
        "params": {"session": "r1", "objective": "  \"收掉契约\"  "}
    }));
    let response = process.read_id("g1");
    assert!(response["result"].is_null(), "{response}");
}

#[test]
fn goal_set_keeps_quotes_that_do_not_wrap_the_whole_objective() {
    let host = fixture(
        json!({"label": "demo", "running": false, "cwd": "C:\\work"}),
        false,
        Some(json!({"goal": "\"A\" 与 \"B\""})),
    );
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");

    process.send(&json!({
        "jsonrpc": "2.0", "id": "g1", "method": "goal.set",
        "params": {"session": "r1", "objective": "\"A\" 与 \"B\""}
    }));
    let response = process.read_id("g1");
    assert!(response["result"].is_null(), "{response}");
}

#[test]
fn a_host_that_did_not_change_the_goal_is_a_business_error() {
    let host = fixture(
        json!({"label": "demo", "running": false, "cwd": "C:\\work", "goal": "收掉契约"}),
        false,
        None,
    );
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");
    let _ = attach(&mut process);

    process.send(&json!({
        "jsonrpc": "2.0", "id": "g1", "method": "goal.pause",
        "params": {"session": "r1"}
    }));
    let response = process.read_id("g1");
    assert_eq!(response["error"]["code"], -32000, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no running goal"),
        "{response}"
    );
}

#[test]
fn goal_set_rejects_budgets_and_empty_objectives() {
    let host = fixture(
        json!({"label": "demo", "running": false, "cwd": "C:\\work"}),
        true,
        None,
    );
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("r1");

    process.send(&json!({
        "jsonrpc": "2.0", "id": "g1", "method": "goal.set",
        "params": {"session": "r1", "objective": "收掉契约", "token_budget": 50000}
    }));
    let response = process.read_id("g1");
    // 预算是宿主启动配置，不按目标设，也不声明 goal.budget
    assert_eq!(response["error"]["code"], -32000, "{response}");
    assert_eq!(host.count("POST /rt/r1/goal"), 0);

    process.send(&json!({
        "jsonrpc": "2.0", "id": "g2", "method": "goal.set",
        "params": {"session": "r1", "objective": "   "}
    }));
    let response = process.read_id("g2");
    assert_eq!(response["error"]["code"], -32602, "{response}");
    assert_eq!(host.count("POST /rt/r1/goal"), 0);
}
