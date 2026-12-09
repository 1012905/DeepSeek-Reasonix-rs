//! Oracle for delete_range.go, delete_range_test.go and
//! delete_range_samedge_test.go: anchor uniqueness/ordering, inclusive and
//! exclusive ranges, brace-completeness guard (with braces inside strings
//! and comments ignored), CRLF and trailing-newline preservation, preview
//! without writing, and the read-policy refusal.

#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use reasonix_tools::abi::{CallContext, PreviewChange, Previewer, Tool};
use reasonix_tools::builtin::{CODE_READ_FORBIDDEN, DeleteRangeTool, EditReadPolicy, FileOverlay};
use serde_json::json;

fn testdir(label: &str) -> (tempfile::TempDir, String) {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).unwrap();
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(&base)
        .unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    (dir, path)
}

fn tool() -> DeleteRangeTool {
    DeleteRangeTool::default()
}

fn run(args: serde_json::Value) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    tool().execute(&CallContext::new(), &args)
}

fn read(path: &str) -> String {
    String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned()
}

fn preview(args: &serde_json::Value) -> Result<PreviewChange, String> {
    tool()
        .capabilities()
        .get::<dyn Previewer>()
        .expect("delete_range must expose the Previewer capability")
        .preview(&CallContext::new(), args)
}

fn as_refusal(err: &(dyn std::error::Error + 'static)) -> Option<reasonix_tools::refusal::Refusal> {
    let mut cur = Some(err);
    while let Some(e) = cur {
        if let Some(r) = e.downcast_ref::<reasonix_tools::refusal::Refusal>() {
            return Some(r.clone());
        }
        cur = e.source();
    }
    None
}

struct ProbeOverlay {
    reads: AtomicUsize,
}

impl FileOverlay for ProbeOverlay {
    fn read_text_file(&self, _path: &str) -> Option<String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Some(String::from("overlay-canary"))
    }
    fn write_text_file(&self, _path: &str, _content: &str) -> std::io::Result<bool> {
        Ok(false)
    }
}

#[test]
fn test_delete_range_basic_returns_diff_and_rewrites_file() {
    let (_g, dir) = testdir("dr-basic");
    let f = Path::new(&dir).join("a.txt");
    std::fs::write(&f, "line1\nline2\nline3\nline4\nline5\n").unwrap();
    let out = run(json!({"path": f, "start_anchor": "line2", "end_anchor": "line4"})).unwrap();
    assert!(
        out.contains("---") && out.contains("+++"),
        "expected diff:\n{out}"
    );
    assert_eq!(read(&f.to_string_lossy()), "line1\nline5\n");
}

#[test]
fn test_delete_range_inclusive_and_exclusive() {
    let (_g, dir) = testdir("dr-inclusive");
    let f = Path::new(&dir).join("a.txt");
    std::fs::write(&f, "line1\nline2\nline3\nline4\nline5\n").unwrap();
    run(json!({"path": f, "start_anchor": "line2", "end_anchor": "line4", "inclusive": true}))
        .unwrap();
    assert_eq!(read(&f.to_string_lossy()), "line1\nline5\n");

    let f2 = Path::new(&dir).join("b.txt");
    std::fs::write(&f2, "line1\nline2\nline3\nline4\nline5\n").unwrap();
    run(json!({"path": f2, "start_anchor": "line2", "end_anchor": "line4", "inclusive": false}))
        .unwrap();
    assert_eq!(read(&f2.to_string_lossy()), "line1\nline2\nline4\nline5\n");
}

#[test]
fn test_delete_range_duplicate_anchor_refuses_and_leaves_file() {
    let (_g, dir) = testdir("dr-dup");
    let f = Path::new(&dir).join("dup.txt");
    let body = "line1\nline2\nline3\nline2\nline5\n";
    std::fs::write(&f, body.as_bytes()).unwrap();
    let err = run(json!({"path": f, "start_anchor": "line2", "end_anchor": "line5"})).unwrap_err();
    assert!(err.to_string().contains("not unique"), "{err}");
    assert_eq!(
        read(&f.to_string_lossy()),
        body,
        "file modified despite error"
    );
}

#[test]
fn test_delete_range_missing_anchor_reports_not_found() {
    let (_g, dir) = testdir("dr-missing");
    let f = Path::new(&dir).join("missing.txt");
    std::fs::write(&f, "line1\nline2\nline3\n").unwrap();
    let err =
        run(json!({"path": f, "start_anchor": "line2", "end_anchor": "no_such_line"})).unwrap_err();
    assert!(err.to_string().contains("not found"), "{err}");
}

#[test]
fn test_delete_range_reversed_anchor_refused() {
    let (_g, dir) = testdir("dr-reversed");
    let f = Path::new(&dir).join("rev.txt");
    std::fs::write(&f, "line1\nline2\nline3\nline4\nline5\n").unwrap();
    let err = run(json!({"path": f, "start_anchor": "line4", "end_anchor": "line2"})).unwrap_err();
    assert!(err.to_string().contains("after"), "{err}");
}

#[test]
fn test_delete_range_rejects_end_anchor_opening_block() {
    let (_g, dir) = testdir("dr-open");
    let f = Path::new(&dir).join("map.html");
    let body = [
        "// map engine",
        "function switchToProvinceMap() {",
        "  redraw();",
        "}",
        "function highlightCurrentOnMap() {",
        "  if (!state.mapInstance) return;",
        "  repaint();",
        "}",
        "",
    ]
    .join("\n");
    std::fs::write(&f, body.as_bytes()).unwrap();
    let err = run(json!({
        "path": f,
        "start_anchor": "// map engine",
        "end_anchor": "function highlightCurrentOnMap() {",
    }))
    .unwrap_err();
    let msg = err.to_string();
    for want in [
        "appears to open a code block",
        "closing line",
        "edit_file/multi_edit",
    ] {
        assert!(msg.contains(want), "error should mention {want:?}: {msg}");
    }
    assert_eq!(
        read(&f.to_string_lossy()),
        body,
        "file modified despite rejected range"
    );
}

#[test]
fn test_delete_range_allows_complete_brace_block() {
    let (_g, dir) = testdir("dr-complete");
    let f = Path::new(&dir).join("map.html");
    let body = [
        "function before() {",
        "  keep();",
        "}",
        "function removeMe() {",
        "  if (ok) {",
        "    redraw();",
        "  }",
        "} // removeMe",
        "function after() {",
        "  keep();",
        "}",
        "",
    ]
    .join("\n");
    std::fs::write(&f, body.as_bytes()).unwrap();
    run(json!({
        "path": f,
        "start_anchor": "function removeMe() {",
        "end_anchor": "} // removeMe",
    }))
    .unwrap();
    let want = [
        "function before() {",
        "  keep();",
        "}",
        "function after() {",
        "  keep();",
        "}",
        "",
    ]
    .join("\n");
    assert_eq!(read(&f.to_string_lossy()), want);
}

#[test]
fn test_delete_range_rejects_closing_brace_without_opening() {
    let (_g, dir) = testdir("dr-close");
    let f = Path::new(&dir).join("map.html");
    let body = [
        "function keepHeader() {",
        "  removeBody();",
        "} // keepHeader",
        "function after() {",
        "  keep();",
        "}",
        "",
    ]
    .join("\n");
    std::fs::write(&f, body.as_bytes()).unwrap();
    let err = run(json!({
        "path": f,
        "start_anchor": "  removeBody();",
        "end_anchor": "} // keepHeader",
    }))
    .unwrap_err();
    let msg = err.to_string();
    for want in ["would cut a code block", "closing brace", "opening brace"] {
        assert!(msg.contains(want), "error should mention {want:?}: {msg}");
    }
    assert_eq!(
        read(&f.to_string_lossy()),
        body,
        "file modified despite rejected range"
    );
}

#[test]
fn test_delete_range_allows_partial_brace_deletion_in_plain_text() {
    let (_g, dir) = testdir("dr-plain");
    let f = Path::new(&dir).join("notes.md");
    let body = [
        "intro",
        "example {",
        "  remove this prose line",
        "}",
        "end",
        "",
    ]
    .join("\n");
    std::fs::write(&f, body.as_bytes()).unwrap();
    run(json!({
        "path": f,
        "start_anchor": "example {",
        "end_anchor": "  remove this prose line",
    }))
    .unwrap();
    let want = ["intro", "}", "end", ""].join("\n");
    assert_eq!(read(&f.to_string_lossy()), want);
}

#[test]
fn test_delete_range_duplicate_anchor_reports_matching_lines() {
    let (_g, dir) = testdir("dr-dup-lines");
    let f = Path::new(&dir).join("dup-separator.js");
    let body = [
        "// ═══════════════════════════════════════",
        "const a = 1;",
        "// ═══════════════════════════════════════",
        "const b = 2;",
        "// ═══════════════════════════════════════",
        "",
    ]
    .join("\n");
    std::fs::write(&f, body.as_bytes()).unwrap();
    let err = run(json!({
        "path": f,
        "start_anchor": "// ═══════════════════════════════════════",
        "end_anchor": "const b = 2;",
    }))
    .unwrap_err();
    let msg = err.to_string();
    for want in [
        "not unique",
        "matching lines include 1, 3, 5",
        "repeated separator lines",
    ] {
        assert!(msg.contains(want), "error should mention {want:?}: {msg}");
    }
}

#[test]
fn test_delete_range_crlf_preserved() {
    let (_g, dir) = testdir("dr-crlf");
    let f = Path::new(&dir).join("crlf.txt");
    std::fs::write(&f, b"line1\r\nline2\r\nline3\r\nline4\r\nline5\r\n").unwrap();
    run(json!({"path": f, "start_anchor": "line2", "end_anchor": "line4"})).unwrap();
    assert_eq!(read(&f.to_string_lossy()), "line1\r\nline5\r\n");
}

#[test]
fn test_delete_range_whole_newline_terminated_file() {
    let (_g, dir) = testdir("dr-whole");
    let f = Path::new(&dir).join("whole.txt");
    std::fs::write(&f, b"line1\n").unwrap();
    run(json!({"path": f, "start_anchor": "line1", "end_anchor": "line1"})).unwrap();
    assert_eq!(read(&f.to_string_lossy()), "");
}

#[test]
fn test_delete_range_exclusive_same_line_refused_without_duplication() {
    let (_g, dir) = testdir("dr-samedge");
    let f = Path::new(&dir).join("f.txt");
    let body = "A\nB\nC\n";
    std::fs::write(&f, body.as_bytes()).unwrap();
    let err = run(json!({
        "path": f,
        "start_anchor": "B",
        "end_anchor": "B",
        "inclusive": false,
    }))
    .unwrap_err();
    assert!(err.to_string().contains("nothing between them"), "{err}");
    assert_eq!(
        read(&f.to_string_lossy()),
        body,
        "exclusive same-line corrupted the file"
    );
}

#[test]
fn test_delete_range_ignores_braces_inside_strings_and_comments() {
    let (_g, dir) = testdir("dr-strcomment");
    let f = Path::new(&dir).join("snippet.js");
    let body = [
        "const a = 1;",
        "const s = \"{\";",
        "// } comment brace",
        "const c = \"}\";",
        "const b = 2;",
    ]
    .join("\n");
    std::fs::write(&f, body.as_bytes()).unwrap();
    // Whole-file delete: the only brace characters live in strings/comments,
    // so the scanner must see no real code block and allow the deletion.
    run(json!({"path": f, "start_anchor": "const a = 1;", "end_anchor": "const b = 2;"})).unwrap();
    assert_eq!(read(&f.to_string_lossy()), "");
}

#[test]
fn test_delete_range_preserves_missing_trailing_newline() {
    let (_g, dir) = testdir("dr-no-newline");
    let f = Path::new(&dir).join("tail.txt");
    let body = "a\nb\nc";
    std::fs::write(&f, body.as_bytes()).unwrap();
    run(json!({
        "path": f,
        "start_anchor": "a",
        "end_anchor": "c",
        "inclusive": false,
    }))
    .unwrap();
    assert_eq!(
        read(&f.to_string_lossy()),
        "a\nc",
        "a trailing newline was invented"
    );
}

#[test]
fn test_delete_range_preview_reports_change_without_writing() {
    let (_g, dir) = testdir("dr-preview");
    let f = Path::new(&dir).join("preview.txt");
    let body = "line1\nline2\nline3\nline4\nline5\n";
    std::fs::write(&f, body).unwrap();
    let change =
        preview(&json!({"path": f, "start_anchor": "line2", "end_anchor": "line4"})).unwrap();
    assert_eq!(change.kind, "modify");
    assert_eq!(change.old_text, body);
    assert_eq!(change.new_text, "line1\nline5\n");
    assert!(change.diff.contains("-line2") || change.diff.contains("-line3"));
    assert_eq!(read(&f.to_string_lossy()), body, "preview touched the disk");
}

#[test]
fn test_delete_range_checks_read_access_without_agent() {
    let (_g, dir) = testdir("dr-access");
    let p = Path::new(&dir).join("private.go");
    let original = "package main\n// PRIVATE_CANARY\nfunc RemoveMe() {}\n";
    std::fs::write(&p, original.as_bytes()).unwrap();
    let probe = Arc::new(ProbeOverlay {
        reads: AtomicUsize::new(0),
    });
    let t = DeleteRangeTool {
        read_policy: EditReadPolicy {
            forbid_roots: vec![p.to_string_lossy().into_owned()],
            ..EditReadPolicy::default()
        },
        overlay: Some(probe.clone()),
        ..DeleteRangeTool::default()
    };
    let err = t
        .execute(
            &CallContext::new(),
            &json!({"path": p, "start_anchor": "package main", "end_anchor": "func RemoveMe() {}"}),
        )
        .unwrap_err();
    let refusal =
        as_refusal(err.as_ref()).unwrap_or_else(|| panic!("expected typed refusal, got {err}"));
    assert_eq!(
        refusal.code, CODE_READ_FORBIDDEN,
        "delete_range bypassed read policy: {err}"
    );
    assert_eq!(
        probe.reads.load(Ordering::SeqCst),
        0,
        "denied operation reached the buffer"
    );
    assert_eq!(
        std::fs::read(&p).unwrap(),
        original.as_bytes(),
        "protected file changed"
    );
}

#[test]
fn test_delete_range_schema_matches_go() {
    let t = tool();
    assert_eq!(t.name(), "delete_range");
    assert_eq!(
        t.description(),
        "Delete a contiguous text range from a file using exact start/end text anchors. Each anchor must match exactly one line. Returns unified diff on success. Use for large deletions — smaller changes should use edit_file."
    );
    assert_eq!(
        t.schema(),
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File path"},
                "start_anchor": {"type": "string", "description": "Exact text of the first line to delete (must be unique in the file)"},
                "end_anchor": {"type": "string", "description": "Exact text of the last line to delete (must be unique in the file)"},
                "inclusive": {"type": "boolean", "description": "Whether to include the anchor lines in the deletion (default true)"}
            },
            "required": ["path", "start_anchor", "end_anchor"]
        })
    );
    assert!(!t.read_only());
    assert!(reasonix_tools::abi::writes_named_paths(&t));
}
