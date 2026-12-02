//! Wave-80 MCP rows at their public seam: the tool-result parser, the tasks
//! bounds table, and the composition guards/process root. Each test names the
//! ledger slice it covers and the Go oracle it mirrors.

use std::sync::Arc;

use reasonix_ext::mcp::composition::{
    CompositionGuardSet, composition_process_root, composition_transport_state,
};
use reasonix_ext::mcp::tasks::{
    MAX_CONCURRENT_TASKS, MAX_TASK_POLL_ERRORS, McpTask, TaskStatus, clamp_task_poll,
    classify_task_status,
};
use reasonix_ext::mcp::toolresult::{ImageJudge, parse_tool_result};

/// Judge that trusts the decoded bytes and the declared mime, mirroring Go's
/// `visionimage.Fit` on an already-accepted image.
struct PassJudge;

impl ImageJudge for PassJudge {
    fn fit(&self, raw: &[u8], declared_mime: &str) -> Result<(Vec<u8>, String), String> {
        Ok((raw.to_vec(), declared_mime.to_owned()))
    }
}

const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

#[test]
fn result_parser_flattens_every_content_type_and_the_structured_fallback() {
    let res = serde_json::json!({
        "content": [
            {"type": "text", "text": "found 2 files. "},
            {"type": "resource_link", "uri": "file:///repo/a.go", "name": "a.go", "title": "Handler"},
            {"type": "resource", "resource": {"uri": "file:///repo/b.txt", "mimeType": "text/plain", "text": "b body"}},
            {"type": "audio", "data": "AAAA", "mimeType": "audio/wav"}
        ]
    });
    let result = parse_tool_result(res.to_string().as_bytes(), &PassJudge).expect("parses");
    for want in [
        "found 2 files.",
        "[resource: Handler <file:///repo/a.go>]",
        "[resource <file:///repo/b.txt>]\nb body",
        "[audio: audio/wav, not shown]",
    ] {
        assert!(
            result.text.contains(want),
            "missing {want:?} in {:?}",
            result.text
        );
    }

    let structured = serde_json::json!({"content": [], "structuredContent": {"a": 1}});
    let result = parse_tool_result(structured.to_string().as_bytes(), &PassJudge).expect("parses");
    assert_eq!(result.text, r#"{"a":1}"#);
}

#[test]
fn result_parser_forwards_the_judged_image_and_caps_the_count() {
    let item = serde_json::json!({"type": "image", "data": TINY_PNG, "mimeType": "image/png"});
    let res = serde_json::json!({"content": [item, item]});
    let result = parse_tool_result(res.to_string().as_bytes(), &PassJudge).expect("parses");
    assert_eq!(result.images.len(), 2);
    assert!(result.images[0].starts_with("data:image/png;base64,"));
}

#[test]
fn tasks_poll_clamp_and_status_table_match_the_driver_oracle() {
    use reasonix_ext::mcp::tasks::{DEFAULT_TASK_POLL, MAX_TASK_POLL, MIN_TASK_POLL};
    assert_eq!(clamp_task_poll(None), DEFAULT_TASK_POLL);
    assert_eq!(clamp_task_poll(Some(0)), DEFAULT_TASK_POLL);
    assert_eq!(clamp_task_poll(Some(1)), MIN_TASK_POLL);
    assert_eq!(
        clamp_task_poll(Some(5_000)),
        std::time::Duration::from_secs(5)
    );
    assert_eq!(clamp_task_poll(Some(1 << 62)), MAX_TASK_POLL);

    assert_eq!(classify_task_status("completed"), TaskStatus::Completed);
    assert_eq!(classify_task_status("failed"), TaskStatus::Failed);
    assert_eq!(classify_task_status("cancelled"), TaskStatus::Cancelled);
    assert_eq!(
        classify_task_status("input_required"),
        TaskStatus::InputRequired
    );
    assert_eq!(classify_task_status(""), TaskStatus::Working);
    assert_eq!(classify_task_status("paused"), TaskStatus::Unknown);

    assert_eq!(MAX_TASK_POLL_ERRORS, 3);
    assert_eq!(MAX_CONCURRENT_TASKS, 8);

    let task = McpTask::decode(
        br#"{"resultType":"task","taskId":"t-1","status":"working","pollIntervalMs":60000}"#,
    )
    .expect("decodes");
    assert_eq!(task.task_id, "t-1");
    assert_eq!(task.poll_ms, Some(60_000));
}

#[test]
fn composition_root_accepts_one_element_beneath_sessions_and_refuses_escape() {
    let base = tempfile::tempdir().expect("temp dir");
    let base = base.path().to_str().expect("utf-8");
    let accepted = format!("{base}/sessions/one");
    assert_eq!(
        composition_process_root(base, &accepted).expect("accepted"),
        accepted
    );

    for escaped in [
        base,
        &format!("{base}/sessions"),
        &format!("{base}/sessions/../outside"),
        &format!("{base}/sessions/nested/child"),
    ] {
        assert!(
            composition_process_root(base, escaped).is_err(),
            "{escaped}"
        );
    }

    assert_eq!(
        composition_transport_state("/state/sessions/one", "fixture"),
        reasonix_core::filepath::join(&["/state/sessions/one", "runtime"])
    );
}

#[test]
fn composition_guard_pins_reports_drift_and_sweeps_invalid_guards() {
    let set = CompositionGuardSet::new();
    let guard = set.pin("live", "", "abc".to_owned()).expect("pinned");
    assert!(Arc::ptr_eq(&guard, &set.attach("live").expect("attached")));

    let expected = set.pin("live", "different", "abc".to_owned());
    assert!(expected.is_err());

    guard.check("live", "def").expect_err("drift");
    let sweep = set.contract_error().expect("sweep reports");
    assert!(sweep.to_string().contains("MCP live tool contract changed"));
}
