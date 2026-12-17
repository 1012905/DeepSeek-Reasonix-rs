mod common;

use common::FakeHost;
use serde_json::{Value, json};

fn initialize() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": "i1",
        "method": "initialize",
        "params": {
            "protocol": { "major": 2, "minor": 0 },
            "client": { "name": "providers-test", "version": "0" },
            "limits": {
                "max_inflight_events_per_session": 128,
                "max_blob_bytes": 33554432
            }
        }
    })
}

/// 标准会话路由 + 管理面路由；管理面测试不碰会话，只借 initialize 的骨架
fn host(routes: Value) -> FakeHost {
    let mut all = common::standard_routes(
        &json!([]),
        &json!({
            "label": "", "running": false, "cwd": "C:\\ws",
            "modelRef": "deepseek/vip", "effort": "high"
        }),
        &json!([]),
    );
    all.as_array_mut()
        .expect("standard routes")
        .extend(routes.as_array().expect("extra routes").iter().cloned());
    FakeHost::scripted(json!({ "routes": all }))
}

fn entry() -> Value {
    json!({
        "name": "acme",
        "displayName": "Acme",
        "kind": "openai",
        "baseUrl": "https://api.acme.test/v1",
        "models": ["m1", "m2"],
        "modelAliases": {"m1": "Fast"},
        "visionModels": ["m2"],
        "modelLimits": {"m1": {"contextWindow": 64000, "maxOutputTokens": 8192}},
        "inheritedLimits": {"m2": {"contextWindow": 128000, "maxOutputTokens": 16384}},
        "modelEfforts": {"m1": {"supportedEfforts": ["low", "high"], "defaultEffort": "high"}},
        "inheritedEfforts": {"m2": {"supportedEfforts": ["low", "high"], "defaultEffort": "low"}},
        "supportedEfforts": ["low", "high"],
        "default": "m1",
        "hasKey": true,
        "headers": {"X-Tenant": "t"},
        "contextWindow": 128000,
        "maxOutputTokens": 16384
    })
}

#[test]
fn support_and_list_expose_the_host_catalog() {
    let host = host(json!([
        {"method": "GET", "path": "/providers", "body": [entry()]},
        {"method": "GET", "path": "/providers/protocols", "body": [
            {"kind": "openai", "label": "OpenAI"},
            {"kind": "anthropic", "label": "Anthropic"}
        ]}
    ]));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("i1");

    process.send(&json!({
        "jsonrpc": "2.0", "id": "s1", "method": "manage.support", "params": {}
    }));
    let support = process.read_id("s1");
    let provider_support = &support["result"]["provider"];
    assert_eq!(provider_support["create"], true);
    assert_eq!(provider_support["update"], true);
    assert_eq!(provider_support["remove"], true);
    assert_eq!(provider_support["probe"], true);
    assert_eq!(provider_support["fields"]["api_key"], true);
    assert_eq!(provider_support["fields"]["headers"], false);
    assert_eq!(provider_support["models"]["fetch"], true);
    assert_eq!(provider_support["protocols"][1]["id"], "anthropic");
    assert_eq!(support["result"]["models"]["fields"]["input"], true);

    process.send(&json!({
        "jsonrpc": "2.0", "id": "l1", "method": "providers.list", "params": {}
    }));
    let response = process.read_id("l1");
    let listed = &response["result"]["providers"][0];
    assert_eq!(listed["id"], "acme");
    assert_eq!(listed["label"], "Acme");
    assert_eq!(listed["protocol"], "openai");
    assert_eq!(listed["base_url"], "https://api.acme.test/v1");
    assert_eq!(listed["has_key"], true);
    assert_eq!(listed["headers"]["X-Tenant"], "t");
    assert_eq!(listed["models"][0]["label"], "Fast");
    assert_eq!(listed["models"][0]["context_window"], 64000);
    assert_eq!(listed["models"][1]["context_window"], 128000);
    assert_eq!(listed["models"][1]["input"], json!(["text", "image"]));
    assert!(!response.to_string().contains("sk-"), "读取不回密钥");
}

#[test]
fn creating_a_provider_posts_only_the_supported_body_and_hides_the_key() {
    let host = host(json!([
        {"method": "GET", "path": "/providers", "body": []},
        {"method": "POST", "path": "/providers", "status": 200, "expect": {
            "name": "acme",
            "kind": "openai",
            "baseUrl": "https://api.acme.test/v1",
            "models": ["m1"],
            "default": "m1",
            "vision": ["m1"],
            "headers": {},
            "apiKey": "sk-secret",
            "authHeader": false,
            "noProxy": false
        }, "body": {"name": "acme", "models": ["m1"]}},
        {"method": "POST", "path": "/providers/display-name", "status": 204,
         "expect": {"names": ["acme"], "displayName": "Acme"}}
    ]));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("i1");

    process.send(&json!({
        "jsonrpc": "2.0", "id": "p1", "method": "provider.save",
        "params": {
            "provider": {
                "id": "acme", "label": "Acme", "protocol": "openai",
                "base_url": "https://api.acme.test/v1", "headers": {},
                "has_key": false, "editable": true, "removable": true,
                "models": [{
                    "id": "m1", "label": "Acme One", "is_default": true,
                    "efforts": ["default"], "input": ["text", "image"]
                }]
            },
            "api_key": "sk-secret"
        }
    }));
    let response = process.read_id("p1");
    let saved = &response["result"]["provider"];
    assert_eq!(saved["id"], "acme");
    assert_eq!(saved["label"], "Acme");
    assert_eq!(saved["has_key"], true);
    // 新建路由不收逐模型声明，所以回填用请求内容；密钥本身绝不出现
    assert_eq!(saved["models"][0]["label"], "Acme One");
    assert_eq!(saved["models"][0]["input"], json!(["text", "image"]));
    assert!(!response.to_string().contains("sk-secret"));
    assert_eq!(host.count("POST /providers"), 1);
    assert_eq!(host.count("POST /providers/display-name"), 1);
}

#[test]
fn creating_a_provider_edits_the_new_entry_with_model_declarations() {
    let created = json!({
        "name": "acme",
        "kind": "openai",
        "baseUrl": "https://api.acme.test/v1",
        "models": ["m1"],
        "visionModels": ["m1"],
        "default": "m1",
        "hasKey": true,
        "headers": {},
        "contextWindow": 0,
        "maxOutputTokens": 0
    });
    let final_entry = json!({
        "name": "acme",
        "displayName": "Acme",
        "kind": "openai",
        "baseUrl": "https://api.acme.test/v1",
        "models": ["m1"],
        "modelAliases": {"m1": "Acme One"},
        "visionModels": ["m1"],
        "modelLimits": {"m1": {"contextWindow": 32000, "maxOutputTokens": 8192}},
        "modelEfforts": {"m1": {"supportedEfforts": ["low"], "defaultEffort": ""}},
        "default": "m1",
        "hasKey": true,
        "headers": {},
        "contextWindow": 0,
        "maxOutputTokens": 0
    });
    let host = host(json!([
        {"method": "GET", "path": "/providers",
         "sequence": [[], [created], [final_entry]]},
        {"method": "POST", "path": "/providers", "status": 200, "expect": {
            "name": "acme",
            "kind": "openai",
            "baseUrl": "https://api.acme.test/v1",
            "models": ["m1"],
            "default": "m1",
            "vision": ["m1"],
            "apiKey": "sk-secret"
        }, "body": {"name": "acme", "models": ["m1"]}},
        {"method": "POST", "path": "/providers/edit", "status": 204, "expect": {
            "name": "acme",
            "models": ["m1"],
            "default": "m1",
            "vision": ["m1"],
            "headers": {},
            "modelAliases": {"m1": "Acme One"},
            "modelLimits": {"m1": {"contextWindow": 32000, "maxOutputTokens": 8192}},
            "modelEfforts": {"m1": {"supportedEfforts": ["low"], "defaultEffort": ""}}
        }},
        {"method": "POST", "path": "/providers/display-name", "status": 204,
         "expect": {"names": ["acme"], "displayName": "Acme"}}
    ]));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("i1");

    process.send(&json!({
        "jsonrpc": "2.0", "id": "p1", "method": "provider.save",
        "params": {
            "provider": {
                "id": "acme", "label": "Acme", "protocol": "openai",
                "base_url": "https://api.acme.test/v1", "headers": {},
                "has_key": false, "editable": true, "removable": true,
                "models": [{
                    "id": "m1", "label": "Acme One", "is_default": true,
                    "efforts": ["default", "low"], "context_window": 32000,
                    "max_output_tokens": 8192, "input": ["text", "image"]
                }]
            },
            "api_key": "sk-secret"
        }
    }));
    let response = process.read_id("p1");
    let saved = &response["result"]["provider"];
    assert_eq!(saved["label"], "Acme");
    assert_eq!(saved["models"][0]["label"], "Acme One");
    assert_eq!(saved["models"][0]["context_window"], 32000);
    assert_eq!(saved["models"][0]["max_output_tokens"], 8192);
    assert!(!response.to_string().contains("sk-secret"));
    assert_eq!(host.count("GET /providers"), 3);
    assert_eq!(host.count("POST /providers"), 1);
    assert_eq!(host.count("POST /providers/edit"), 1);
    assert_eq!(host.count("POST /providers/display-name"), 1);
}

#[test]
fn editing_a_provider_renames_it_and_refreshes_the_entry() {
    let mut updated = entry();
    updated["displayName"] = json!("Acme Pro");
    let host = host(json!([
        {"method": "GET", "path": "/providers",
         "sequence": [[entry()], [entry()], [updated]]},
        {"method": "POST", "path": "/providers/edit", "status": 204, "expect": {
            "name": "acme",
            "models": ["m1", "m2"],
            "default": "m1",
            "modelAliases": {"m1": "Fast"},
            "modelLimits": {"m1": {"contextWindow": 64000, "maxOutputTokens": 8192}},
            "modelEfforts": {"m1": {"supportedEfforts": ["low", "high"], "defaultEffort": "high"}}
        }},
        {"method": "POST", "path": "/providers/display-name", "status": 204,
         "expect": {"names": ["acme"], "displayName": "Acme Pro"}}
    ]));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("i1");

    process.send(&json!({
        "jsonrpc": "2.0", "id": "l1", "method": "providers.list", "params": {}
    }));
    let listed = process.read_id("l1");
    let mut current = listed["result"]["providers"][0].clone();
    current["label"] = json!("Acme Pro");

    process.send(&json!({
        "jsonrpc": "2.0", "id": "p1", "method": "provider.save",
        "params": {"provider": current}
    }));
    let response = process.read_id("p1");
    assert_eq!(
        response["result"]["provider"]["label"], "Acme Pro",
        "{response}"
    );
    assert_eq!(host.count("GET /providers"), 3);
    assert_eq!(host.count("POST /providers/edit"), 1);
    assert_eq!(host.count("POST /providers/display-name"), 1);
}

#[test]
fn removing_and_probing_a_provider_use_the_host_routes() {
    let host = host(json!([
        {"method": "POST", "path": "/providers/remove", "status": 204,
         "expect": {"name": "acme"}},
        {"method": "POST", "path": "/providers/probe", "status": 200,
         "expect": {"baseUrl": "https://api.probe.test/v1", "apiKey": "sk-probe"},
         "body": {
             "kind": "openai", "baseUrl": "https://api.probe.test/v1",
             "kinds": ["openai"], "models": ["a", "b"], "default": "b",
             "efforts": ["low"], "vision": ["a"], "ambiguous": true
         }}
    ]));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("i1");

    process.send(&json!({
        "jsonrpc": "2.0", "id": "r1", "method": "provider.remove",
        "params": {"id": "acme"}
    }));
    let removed = process.read_id("r1");
    assert!(removed["result"].is_null());

    process.send(&json!({
        "jsonrpc": "2.0", "id": "b1", "method": "provider.probe",
        "params": {
            "provider": "acme",
            "base_url": "https://api.probe.test/v1",
            "headers": {"X-Tenant": "t"},
            "api_key": "sk-probe"
        }
    }));
    let response = process.read_id("b1");
    let probe = &response["result"];
    assert_eq!(probe["protocol"], "openai");
    assert_eq!(probe["protocols"], json!(["openai"]));
    assert_eq!(probe["models"][0]["input"], json!(["text", "image"]));
    assert_eq!(probe["models"][1]["is_default"], true);
    assert_eq!(probe["models"][1]["efforts"], json!(["default", "low"]));
    assert_eq!(probe["warnings"].as_array().map(Vec::len), Some(1));
    assert!(!response.to_string().contains("sk-probe"));
}

#[test]
fn a_forbidden_edit_surfaces_as_a_business_error() {
    let host = host(json!([
        {"method": "GET", "path": "/providers", "body": [entry()]},
        {"method": "POST", "path": "/providers/edit", "status": 403,
         "text": "provider.editing_disabled"}
    ]));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("i1");

    process.send(&json!({
        "jsonrpc": "2.0", "id": "l1", "method": "providers.list", "params": {}
    }));
    let listed = process.read_id("l1");
    let current = listed["result"]["providers"][0].clone();

    process.send(&json!({
        "jsonrpc": "2.0", "id": "p1", "method": "provider.save",
        "params": {"provider": current, "api_key": "sk-secret"}
    }));
    let response = process.read_id("p1");
    assert_eq!(response["error"]["code"], -32000, "{response}");
    assert_eq!(response["error"]["data"]["error"]["code"], "auth");
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("provider.editing_disabled")),
        "{response}"
    );
    assert!(!response.to_string().contains("sk-secret"));
}

#[test]
fn model_save_stays_unavailable_without_a_models_edit_surface() {
    let host = host(json!([]));
    let mut process = host.adapter();
    process.send(&initialize());
    let _ = process.read_id("i1");

    process.send(&json!({
        "jsonrpc": "2.0", "id": "m1", "method": "model.save", "params": {}
    }));
    let response = process.read_id("m1");
    assert_eq!(response["error"]["code"], -32011, "{response}");
    assert_eq!(response["error"]["data"]["error"]["code"], "protocol");
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("models.edit")),
        "{response}"
    );
}
