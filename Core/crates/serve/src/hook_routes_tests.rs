//! Hook settings route tests: the catalog over two temp scopes, the wholesale
//! save (unknown keys preserved), typed refusals, and a real dry run.

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::*;

fn tempdir() -> tempfile::TempDir {
    crate::test_support::tempdir()
}

fn home(tmp: &tempfile::TempDir) -> PathBuf {
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("temp home");
    home
}

fn project(tmp: &tempfile::TempDir) -> PathBuf {
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join(".reasonix")).expect("temp project");
    project
}

fn router(home: &Path, project: &Path) -> Router {
    hook_routes(home.to_path_buf(), project.to_string_lossy().into_owned())
}

async fn call(
    router: Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .expect("request");
    let response = router.oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("response body");
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("JSON response")
    };
    (status, value)
}

#[tokio::test]
async fn catalog_lists_both_scopes_and_the_kernel_event_table() {
    let tmp = tempdir();
    let home = home(&tmp);
    let project = project(&tmp);
    std::fs::write(
        home.join("settings.json"),
        r#"{
          "theme": "dark",
          "hooks": {
            "PreToolUse": [{"match": "Bash", "command": "echo hi", "timeout": 1200}],
            "Stop": [{"command": "echo done"}]
          }
        }"#,
    )
    .expect("global fixture");
    std::fs::write(
        project.join(".reasonix").join("settings.json"),
        r#"{"hooks":{"UserPromptSubmit":[{"command":"   "}]}}"#,
    )
    .expect("project fixture");

    let (status, body) = call(router(&home, &project), Method::GET, "/hooks", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sources"].as_array().expect("sources").len(), 2);
    assert_eq!(body["sources"][0]["scope"], "project");
    assert_eq!(body["sources"][0]["status"], "ok");
    assert_eq!(body["sources"][0]["hookCount"], 1);
    assert_eq!(body["sources"][1]["scope"], "global");
    assert_eq!(body["sources"][1]["status"], "ok");
    assert_eq!(body["sources"][1]["hookCount"], 2);
    assert_eq!(
        body["projectPath"],
        project
            .join(".reasonix")
            .join("settings.json")
            .to_string_lossy()
            .as_ref()
    );
    assert_eq!(
        body["globalPath"],
        home.join("settings.json").to_string_lossy().as_ref()
    );

    let events = body["events"].as_array().expect("events");
    assert_eq!(events.len(), 14);
    assert_eq!(events[0]["name"], "PreToolUse");
    assert_eq!(events[0]["blocking"], true);
    assert_eq!(events[0]["usesMatch"], true);
    let stop = events
        .iter()
        .find(|event| event["name"] == "Stop")
        .expect("Stop is a known event");
    assert_eq!(stop["blocking"], false);
    assert_eq!(stop["usesMatch"], false);

    let hooks = body["hooks"].as_array().expect("hooks");
    assert_eq!(hooks.len(), 3);
    assert_eq!(hooks[0]["scope"], "project");
    assert_eq!(hooks[0]["event"], "UserPromptSubmit");
    assert!(
        hooks[0]["issues"]
            .as_array()
            .expect("issues")
            .iter()
            .any(|issue| issue
                .as_str()
                .is_some_and(|text| text.contains("no command")))
    );
    let pre = hooks
        .iter()
        .find(|hook| hook["event"] == "PreToolUse")
        .expect("the global PreToolUse rule");
    assert_eq!(pre["scope"], "global");
    assert_eq!(pre["match"], "Bash");
    assert_eq!(pre["timeout"], 1200);
    assert_eq!(pre["blocking"], true);
    assert_eq!(pre["usesMatch"], true);
    assert!(
        pre["source"]
            .as_str()
            .is_some_and(|path| path.ends_with("settings.json"))
    );
}

#[tokio::test]
async fn catalog_reports_missing_and_malformed_sources() {
    let tmp = tempdir();
    let home = home(&tmp);
    let project = project(&tmp);

    let (status, body) = call(router(&home, &project), Method::GET, "/hooks", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sources"][0]["status"], "missing");
    assert_eq!(body["sources"][1]["status"], "missing");
    assert!(body["hooks"].as_array().expect("hooks").is_empty());

    std::fs::write(home.join("settings.json"), "{ not json").expect("broken fixture");
    let (_, body) = call(router(&home, &project), Method::GET, "/hooks", None).await;
    assert_eq!(body["sources"][1]["status"], "malformed");
    assert!(
        body["sources"][1]["parseError"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );
}

#[tokio::test]
async fn save_replaces_the_hooks_block_and_preserves_every_other_key() {
    let tmp = tempdir();
    let home = home(&tmp);
    std::fs::write(
        home.join("settings.json"),
        r#"{
          "theme": "dark",
          "desktop": {"max_workspaces": 3},
          "hooks": {"Stop": [{"command": "old"}]}
        }"#,
    )
    .expect("fixture");

    let body = json!({
        "scope": "user",
        "hooks": [{
            "event": "PreToolUse",
            "match": "Bash",
            "command": "  echo hi  ",
            "description": "  say hi  ",
            "timeout": 1200,
            "cwd": "",
            "scope": "global",
            "source": "/somewhere/settings.json",
            "blocking": true,
            "usesMatch": true,
            "readOnly": false,
            "issues": ["stale"],
            "future": {"keep": true}
        }]
    });
    let (status, _) = call(
        router(&home, Path::new("")),
        Method::POST,
        "/hooks",
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let saved: Value =
        serde_json::from_slice(&std::fs::read(home.join("settings.json")).expect("saved settings"))
            .expect("saved JSON");
    assert_eq!(saved["theme"], "dark");
    assert_eq!(saved["desktop"]["max_workspaces"], 3);
    assert!(
        saved["hooks"].get("Stop").is_none(),
        "the save replaces the block"
    );
    let rule = &saved["hooks"]["PreToolUse"][0];
    assert_eq!(rule["command"], "echo hi");
    assert_eq!(rule["description"], "say hi");
    assert_eq!(rule["match"], "Bash");
    assert_eq!(rule["timeout"], 1200);
    assert_eq!(rule["future"]["keep"], true);
    for derived in [
        "event",
        "scope",
        "source",
        "blocking",
        "usesMatch",
        "readOnly",
        "issues",
    ] {
        assert!(
            rule.get(derived).is_none(),
            "{derived} is catalog-derived, not a setting"
        );
    }

    let (status, catalog) = call(router(&home, Path::new("")), Method::GET, "/hooks", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(catalog["hooks"][0]["command"], "echo hi");
}

#[tokio::test]
async fn save_requires_the_hooks_array_and_writes_the_project_scope() {
    let tmp = tempdir();
    let home = home(&tmp);
    let project = project(&tmp);
    std::fs::write(home.join("settings.json"), r#"{"theme":"dark"}"#).expect("global fixture");

    let (status, envelope) = call(
        router(&home, &project),
        Method::POST,
        "/hooks",
        Some(json!({"scope": "user"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(envelope["code"], crate::refuse::MISSING_FIELD);
    assert_eq!(
        std::fs::read_to_string(home.join("settings.json")).expect("global after refusal"),
        r#"{"theme":"dark"}"#
    );

    let (status, _) = call(
        router(&home, &project),
        Method::POST,
        "/hooks",
        Some(json!({
            "scope": "project",
            "hooks": [{"event": "Stop", "command": "echo done"}]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let saved: Value = serde_json::from_slice(
        &std::fs::read(project.join(".reasonix").join("settings.json")).expect("project settings"),
    )
    .expect("project JSON");
    assert_eq!(saved["hooks"]["Stop"][0]["command"], "echo done");
    assert_eq!(
        std::fs::read_to_string(home.join("settings.json")).expect("global untouched"),
        r#"{"theme":"dark"}"#
    );
}

#[tokio::test]
async fn save_refuses_rules_it_cannot_store() {
    let tmp = tempdir();
    let home = home(&tmp);
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).expect("outside dir");
    let outside = outside.to_string_lossy().into_owned();

    let cases = [
        (
            json!({"scope": "user", "hooks": [{"event": "Nope", "command": "x"}]}),
            HOOKS_UNKNOWN_EVENT,
        ),
        (
            json!({"scope": "user", "hooks": [{"event": "Stop", "command": "   "}]}),
            HOOKS_EMPTY_COMMAND,
        ),
        (
            json!({"scope": "user", "hooks": [{"event": "Stop", "command": "x", "timeout": 700000}]}),
            HOOKS_TIMEOUT_OUT_OF_RANGE,
        ),
        (
            json!({"scope": "user", "hooks": [{"event": "PreToolUse", "match": "[", "command": "x"}]}),
            HOOKS_INVALID_MATCH,
        ),
        (
            json!({"scope": "user", "hooks": [{"event": "Stop", "command": "x", "cwd": outside}]}),
            HOOKS_CWD_OUTSIDE,
        ),
        (json!({"scope": "project", "hooks": []}), HOOKS_NO_PROJECT),
        (json!({"scope": "plugin", "hooks": []}), HOOKS_READ_ONLY),
    ];
    for (body, code) in cases {
        let (status, envelope) = call(
            router(&home, Path::new("")),
            Method::POST,
            "/hooks",
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(envelope["code"], code, "{body}");
    }
}

#[tokio::test]
async fn save_leaves_a_malformed_settings_file_untouched() {
    let tmp = tempdir();
    let home = home(&tmp);
    let path = home.join("settings.json");
    std::fs::write(&path, "{ nope").expect("broken fixture");
    let before = std::fs::read(&path).expect("read before");

    let (status, envelope) = call(
        router(&home, Path::new("")),
        Method::POST,
        "/hooks",
        Some(json!({
            "scope": "user",
            "hooks": [{"event": "Stop", "command": "echo done"}]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(envelope["code"], HOOKS_SETTINGS_MALFORMED);
    assert_eq!(std::fs::read(&path).expect("read after"), before);
}

#[tokio::test]
async fn dry_run_blocks_a_gating_event_and_only_warns_on_a_post_event() {
    let tmp = tempdir();
    let home = home(&tmp);
    let router = router(&home, Path::new(""));

    let (status, blocked) = call(
        router.clone(),
        Method::POST,
        "/hooks/dry-run",
        Some(json!({"event": "PreToolUse", "command": "exit 2", "timeout": 5000})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(blocked["decision"], "block");
    assert_eq!(blocked["exitCode"], 2);
    assert_eq!(blocked["blocks"], true);

    let (status, warned) = call(
        router,
        Method::POST,
        "/hooks/dry-run",
        Some(json!({"event": "PostToolUse", "command": "exit 2"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(warned["decision"], "warn");
    assert_eq!(warned["exitCode"], 2);
    assert_eq!(warned["blocks"], false);
}

#[tokio::test]
async fn dry_run_captures_output_and_kills_a_timeout() {
    let tmp = tempdir();
    let home = home(&tmp);

    let (status, output) = call(
        router(&home, Path::new("")),
        Method::POST,
        "/hooks/dry-run",
        Some(json!({"event": "PostToolUseFailure", "command": "echo hook-ran"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(output["decision"], "pass");
    assert!(
        output["stdout"]
            .as_str()
            .is_some_and(|stdout| stdout.contains("hook-ran"))
    );

    #[cfg(windows)]
    let slow = "ping -n 40 127.0.0.1 > NUL 2> NUL";
    #[cfg(not(windows))]
    let slow = "sleep 30 >/dev/null 2>&1";
    let (status, timed) = call(
        router(&home, Path::new("")),
        Method::POST,
        "/hooks/dry-run",
        Some(json!({"event": "PreToolUse", "command": slow, "timeout": 50})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(timed["decision"], "block");
    assert_eq!(timed["timedOut"], true);
    assert_eq!(timed["blocks"], true);
    assert!(
        timed["durationMs"]
            .as_i64()
            .is_some_and(|elapsed| elapsed < 15_000),
        "a 30s command killed at 50ms must not report its full run (duration: {})",
        timed["durationMs"]
    );
}

#[tokio::test]
async fn dry_run_refuses_a_cwd_outside_the_allowed_roots() {
    let tmp = tempdir();
    let home = home(&tmp);
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).expect("outside dir");

    let (status, envelope) = call(
        router(&home, Path::new("")),
        Method::POST,
        "/hooks/dry-run",
        Some(json!({
            "event": "Stop",
            "command": "echo x",
            "cwd": outside.to_string_lossy()
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(envelope["code"], HOOKS_CWD_OUTSIDE);
}

#[tokio::test]
async fn dry_run_does_not_run_a_rule_whose_matcher_excludes_the_sample_tool() {
    let tmp = tempdir();
    let home = home(&tmp);
    let (status, output) = call(
        router(&home, Path::new("")),
        Method::POST,
        "/hooks/dry-run",
        Some(json!({
            "event": "PreToolUse",
            "match": "Bash",
            "command": "echo should-not-run"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(output["decision"], "pass");
    assert!(
        output.get("stdout").is_none(),
        "a matcher that excludes edit_file must not execute the command"
    );
}

fn body(fields: Value) -> Map<String, Value> {
    fields.as_object().expect("an object body").clone()
}

async fn refusal(response: Response) -> (StatusCode, String) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("refusal body");
    let envelope: Value = serde_json::from_slice(&bytes).expect("refusal envelope");
    (
        status,
        envelope["code"].as_str().unwrap_or_default().to_owned(),
    )
}

#[tokio::test]
async fn a_draft_rule_falls_back_to_the_events_own_fuse() {
    let rule = draft_rule(&body(
        json!({"event": "PreToolUse", "command": " echo hi "}),
    ))
    .expect("a well-formed request names a rule");
    assert_eq!(rule.event, "PreToolUse");
    assert_eq!(rule.command, "echo hi");
    assert_eq!(rule.match_pattern, "");
    assert_eq!(rule.timeout_ms, GATING_TIMEOUT_MS);

    let post = draft_rule(&body(json!({"event": "Stop", "command": "echo hi"})))
        .expect("a non-gating event names a rule");
    assert_eq!(post.timeout_ms, EVENT_TIMEOUT_MS);

    let stated = draft_rule(&body(json!({
        "event": "Stop",
        "command": "echo hi",
        "match": " Bash ",
        "timeout": 250
    })))
    .expect("a stated field wins over the event default");
    assert_eq!(stated.timeout_ms, 250);
    assert_eq!(stated.match_pattern, "Bash");
}

#[tokio::test]
async fn a_draft_rule_refuses_the_shapes_the_editor_cannot_save() {
    let (status, code) = refusal(draft_rule(&body(json!({"command": "echo"}))).unwrap_err()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, crate::refuse::MISSING_FIELD);

    let (status, code) =
        refusal(draft_rule(&body(json!({"event": "Nope", "command": "echo"}))).unwrap_err()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, HOOKS_UNKNOWN_EVENT);

    let (status, code) =
        refusal(draft_rule(&body(json!({"event": "Stop", "command": "  "}))).unwrap_err()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, HOOKS_EMPTY_COMMAND);

    let (status, code) =
        refusal(draft_rule(&body(json!({"event": "Stop", "command": 7}))).unwrap_err()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, HOOKS_BAD_RULE);

    let (status, code) = refusal(
        draft_rule(&body(
            json!({"event": "PreToolUse", "command": "echo", "match": "("}),
        ))
        .unwrap_err(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, HOOKS_INVALID_MATCH);

    let (status, code) = refusal(
        draft_rule(&body(
            json!({"event": "Stop", "command": "echo", "timeout": 99_999_999}),
        ))
        .unwrap_err(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, HOOKS_TIMEOUT_OUT_OF_RANGE);

    let (status, code) = refusal(
        draft_rule(&body(
            json!({"event": "Stop", "command": "echo", "timeout": "3"}),
        ))
        .unwrap_err(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, HOOKS_BAD_RULE);
}
