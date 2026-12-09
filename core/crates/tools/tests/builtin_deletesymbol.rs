//! Oracle for delete_symbol.go and delete_symbol_test.go: func/method/type
//! deletion, multi-line const/var specs, multi-match and multi-name-spec
//! refusal, not-found, non-Go rejection, preview without writing, and the
//! Go schema. The declaration set comes from the hand-written goscan scanner.

#![forbid(unsafe_code)]

use std::path::Path;

use reasonix_tools::abi::{CallContext, PreviewChange, Previewer, Tool};
use reasonix_tools::builtin::DeleteSymbolTool;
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

fn tool() -> DeleteSymbolTool {
    DeleteSymbolTool::default()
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
        .expect("delete_symbol must expose the Previewer capability")
        .preview(&CallContext::new(), args)
}

#[test]
fn test_delete_symbol_go_func() {
    let (_g, dir) = testdir("ds-func");
    let f = Path::new(&dir).join("example.go");
    let src = "package example\n\nfunc Greet() string {\n\treturn \"hello\"\n}\n\nfunc Farewell() string {\n\treturn \"bye\"\n}\n";
    std::fs::write(&f, src).unwrap();

    let out = run(json!({"path": f, "name": "Greet"})).unwrap();
    assert!(
        out.contains("---") && out.contains("+++"),
        "expected unified diff:\n{out}"
    );
    let got = read(&f.to_string_lossy());
    assert!(!got.contains("Greet"), "Greet was not deleted:\n{got}");
    assert!(
        got.contains("Farewell"),
        "Farewell was incorrectly deleted:\n{got}"
    );
}

#[test]
fn test_delete_symbol_method() {
    let (_g, dir) = testdir("ds-method");
    let f = Path::new(&dir).join("example.go");
    let src = "package example\n\ntype Server struct{}\n\nfunc (s *Server) Start() error { return nil }\nfunc (s *Server) Stop() error { return nil }\n";
    std::fs::write(&f, src).unwrap();

    let out =
        run(json!({"path": f, "name": "Start", "kind": "method", "parent": "Server"})).unwrap();
    assert!(out.contains("---"), "expected unified diff:\n{out}");
    let got = read(&f.to_string_lossy());
    assert!(!got.contains("Start"), "Start was not deleted:\n{got}");
    assert!(got.contains("Stop"), "Stop was incorrectly deleted:\n{got}");
}

#[test]
fn test_delete_symbol_type() {
    let (_g, dir) = testdir("ds-type");
    let f = Path::new(&dir).join("example.go");
    let src = "package example\n\ntype User struct {\n\tName string\n}\n\ntype Admin struct {\n\tRole string\n}\n";
    std::fs::write(&f, src).unwrap();

    let out = run(json!({"path": f, "name": "User", "kind": "type"})).unwrap();
    assert!(out.contains("---"), "expected unified diff:\n{out}");
    let got = read(&f.to_string_lossy());
    assert!(
        !got.contains("type User"),
        "User type was not deleted:\n{got}"
    );
    assert!(
        got.contains("Admin"),
        "Admin was incorrectly deleted:\n{got}"
    );
}

#[test]
fn test_delete_symbol_multi_line_value_spec() {
    let (_g, dir) = testdir("ds-multiline");
    let f = Path::new(&dir).join("example.go");
    let src = "package example\n\nvar Tools = []string{\n\t\"a\",\n\t\"b\",\n}\n\nconst Banner = `line1\nline2`\n\nfunc Keep() {}\n";
    std::fs::write(&f, src).unwrap();

    run(json!({"path": f, "name": "Tools", "kind": "var"})).unwrap();
    run(json!({"path": f, "name": "Banner", "kind": "const"})).unwrap();

    let got = read(&f.to_string_lossy());
    for leftover in ["Tools", "Banner", "line1", "\"a\""] {
        assert!(
            !got.contains(leftover),
            "multi-line value left {leftover:?} dangling:\n{got}"
        );
    }
    assert!(
        got.contains("func Keep"),
        "Keep was incorrectly deleted:\n{got}"
    );
}

#[test]
fn test_delete_symbol_multi_match() {
    let (_g, dir) = testdir("ds-multimatch");
    let f = Path::new(&dir).join("example.go");
    let src = "package example\n\ntype Foo struct{}\ntype Foo int\n";
    std::fs::write(&f, src).unwrap();

    let err = run(json!({"path": f, "name": "Foo"})).unwrap_err();
    assert!(
        err.to_string().contains("Multiple"),
        "expected multi-match error, got {err}"
    );
}

#[test]
fn test_delete_symbol_rejects_multi_name_value_spec() {
    let (_g, dir) = testdir("ds-multiname");
    let f = Path::new(&dir).join("example.go");
    let src = "package example\n\nvar A, B = 1, 2\nconst C, D = 3, 4\n";
    std::fs::write(&f, src).unwrap();

    let err = run(json!({"path": f, "name": "A", "kind": "var"})).unwrap_err();
    assert!(
        err.to_string().contains("multi-name"),
        "expected multi-name var error, got {err}"
    );
    let err = run(json!({"path": f, "name": "C", "kind": "const"})).unwrap_err();
    assert!(
        err.to_string().contains("multi-name"),
        "expected multi-name const error, got {err}"
    );
    assert_eq!(
        read(&f.to_string_lossy()),
        src,
        "file modified despite rejected delete"
    );
}

#[test]
fn test_delete_symbol_not_found() {
    let (_g, dir) = testdir("ds-notfound");
    let f = Path::new(&dir).join("example.go");
    std::fs::write(&f, "package example\n").unwrap();

    let err = run(json!({"path": f, "name": "NoSuchFunc"})).unwrap_err();
    assert!(
        err.to_string().contains("not found"),
        "expected not-found error, got {err}"
    );
}

#[test]
fn test_delete_symbol_non_go_file() {
    let (_g, dir) = testdir("ds-nongo");
    let f = Path::new(&dir).join("script.py");
    std::fs::write(&f, "def hello():\n    pass\n").unwrap();

    let err = run(json!({"path": f, "name": "hello"})).unwrap_err();
    assert!(
        err.to_string().contains("only supports Go"),
        "expected unsupported-language error, got {err}"
    );
}

#[test]
fn test_delete_symbol_preview_leaves_disk_untouched() {
    let (_g, dir) = testdir("ds-preview");
    let f = Path::new(&dir).join("example.go");
    let src = "package main\n\nfunc main() {}\n\nfunc helper() {}\n";
    std::fs::write(&f, src).unwrap();

    let change = preview(&json!({"path": f, "name": "helper"})).unwrap();
    assert!(
        change.diff.contains("helper"),
        "diff missing helper:\n{}",
        change.diff
    );
    assert_eq!(read(&f.to_string_lossy()), src, "preview touched the disk");
}

#[test]
fn test_delete_symbol_removes_the_attached_doc_comment() {
    let (_g, dir) = testdir("ds-doc");
    let f = Path::new(&dir).join("example.go");
    let src = "package example\n\n// Greet greets the caller.\nfunc Greet() string {\n\treturn \"hello\"\n}\n\nfunc Farewell() string {\n\treturn \"bye\"\n}\n";
    std::fs::write(&f, src).unwrap();

    run(json!({"path": f, "name": "Greet"})).unwrap();
    let got = read(&f.to_string_lossy());
    assert!(
        !got.contains("Greet greets"),
        "doc comment was orphaned above the next symbol:\n{got}"
    );
    assert!(got.contains("Farewell"));
}

#[test]
fn test_delete_symbol_grouped_spec_keeps_group_doc_and_sibling() {
    let (_g, dir) = testdir("ds-groupdoc");
    let f = Path::new(&dir).join("example.go");
    let src = "package p\n\n// Group doc.\nconst (\n\t// ADoc.\n\tA = 1\n\tB = 2\n)\n";
    std::fs::write(&f, src).unwrap();

    run(json!({"path": f, "name": "A", "kind": "const"})).unwrap();
    let got = read(&f.to_string_lossy());
    assert!(!got.contains("ADoc"), "the spec's own doc must go:\n{got}");
    assert!(!got.contains("A = 1"), "the spec must go:\n{got}");
    assert!(
        got.contains("Group doc."),
        "the group doc must stay:\n{got}"
    );
    assert!(got.contains("B = 2"), "the sibling spec must stay:\n{got}");
}

#[test]
fn test_delete_symbol_schema_matches_go() {
    let t = tool();
    assert_eq!(t.name(), "delete_symbol");
    assert_eq!(
        t.description(),
        "Delete a named symbol (function, method, type, interface, const, var) from a Go source file using AST parsing. For non-Go files, use delete_range with manual anchors."
    );
    assert_eq!(
        t.schema(),
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path to the source file"},
                "name": {"type": "string", "description": "Name of the symbol to delete"},
                "kind": {"type": "string", "description": "Optional kind filter: func, method, type, interface, const, var"},
                "parent": {"type": "string", "description": "Optional parent struct name for method disambiguation"}
            },
            "required": ["path", "name"]
        })
    );
    assert!(!t.read_only());
    assert!(reasonix_tools::abi::writes_named_paths(&t));
}
