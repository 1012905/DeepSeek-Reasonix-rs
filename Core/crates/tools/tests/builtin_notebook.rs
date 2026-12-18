//! Oracle for notebookedit.go and notebookedit_test.go: replace/insert/delete
//! a cell by index or id, code↔markdown output normalization, source alias
//! acceptance, top-level key round-trip, targeting errors, and the
//! Previewer matching what Execute persists.

#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::Arc;

use reasonix_tools::abi::{CallContext, PreviewChange, Previewer, Tool};
use reasonix_tools::builtin::NotebookEditTool;
use serde_json::{Value, json};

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

const SAMPLE: &str = r##"{
 "cells": [
  {"cell_type": "markdown", "id": "intro", "metadata": {}, "source": ["# Title\n", "text"]},
  {"cell_type": "code", "id": "c1", "metadata": {}, "execution_count": 5, "outputs": [{"output_type": "stream", "text": "old"}], "source": ["print(1)\n"]}
 ],
 "metadata": {"kernelspec": {"name": "python3"}},
 "nbformat": 4,
 "nbformat_minor": 5
}"##;

fn write_notebook(dir: &str, name: &str, body: &str) -> String {
    let p = Path::new(dir).join(name);
    std::fs::write(&p, body.as_bytes()).unwrap();
    p.to_string_lossy().into_owned()
}

fn tool() -> NotebookEditTool {
    NotebookEditTool::default()
}

fn run(args: Value) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    tool().execute(&CallContext::new(), &args)
}

fn read_top(path: &str) -> Value {
    let data = std::fs::read(path).unwrap();
    serde_json::from_slice(&data).expect("result is not valid notebook JSON")
}

fn read_cells(path: &str) -> Vec<Value> {
    read_top(path)["cells"].as_array().unwrap().clone()
}

fn source_of(cell: &Value) -> String {
    cell["source"].to_string()
}

fn preview(args: &Value) -> Result<PreviewChange, String> {
    tool()
        .capabilities()
        .get::<dyn Previewer>()
        .expect("notebook_edit must expose the Previewer capability")
        .preview(&CallContext::new(), args)
}

#[test]
fn test_notebook_replace_by_source_clears_outputs() {
    let (_g, dir) = testdir("nb-replace");
    let p = write_notebook(&dir, "nb.ipynb", SAMPLE);
    run(json!({"path": p, "cell_number": 1, "new_source": "print(42)\n"})).unwrap();
    let cells = read_cells(&p);
    assert_eq!(cells.len(), 2, "replace changed cell count");
    assert!(
        source_of(&cells[1]).contains("print(42)"),
        "source not replaced: {}",
        source_of(&cells[1])
    );
    assert_eq!(
        cells[1]["outputs"].to_string(),
        "[]",
        "outputs not cleared: {}",
        cells[1]["outputs"]
    );
    assert_eq!(
        cells[1]["execution_count"].to_string(),
        "null",
        "execution_count not cleared"
    );
}

#[test]
fn test_notebook_retype_normalizes_outputs() {
    let (_g, dir) = testdir("nb-retype");
    let p = write_notebook(&dir, "nb.ipynb", SAMPLE);
    run(json!({"path": p, "cell_number": 1, "cell_type": "markdown", "new_source": "# now md"}))
        .unwrap();
    let md = &read_cells(&p)[1];
    assert!(
        !md.as_object().unwrap().contains_key("outputs"),
        "code→markdown left outputs"
    );
    assert!(
        !md.as_object().unwrap().contains_key("execution_count"),
        "code→markdown left execution_count"
    );

    run(json!({"path": p, "cell_number": 0, "cell_type": "code", "new_source": "y = 2\n"}))
        .unwrap();
    let code = &read_cells(&p)[0];
    assert_eq!(
        code["outputs"].to_string(),
        "[]",
        "markdown→code missing outputs scaffolding"
    );
    assert_eq!(
        code["execution_count"].to_string(),
        "null",
        "markdown→code missing execution_count"
    );
}

#[test]
fn test_notebook_replace_by_id() {
    let (_g, dir) = testdir("nb-id");
    let p = write_notebook(&dir, "nb.ipynb", SAMPLE);
    run(json!({"path": p, "cell_id": "intro", "new_source": "# New"})).unwrap();
    let cells = read_cells(&p);
    assert!(
        source_of(&cells[0]).contains("# New"),
        "cell_id target not replaced: {}",
        source_of(&cells[0])
    );
}

#[test]
fn test_notebook_insert_after() {
    let (_g, dir) = testdir("nb-insert");
    let p = write_notebook(&dir, "nb.ipynb", SAMPLE);
    run(json!({"path": p, "edit_mode": "insert", "cell_number": 0, "cell_type": "code", "new_source": "x = 1\n"})).unwrap();
    let cells = read_cells(&p);
    assert_eq!(
        cells.len(),
        3,
        "insert should add a cell, got {}",
        cells.len()
    );
    assert_eq!(cells[1]["cell_type"].to_string(), "\"code\"");
    assert!(
        source_of(&cells[1]).contains("x = 1"),
        "inserted source wrong: {}",
        source_of(&cells[1])
    );
    assert!(
        cells[1].as_object().unwrap().contains_key("outputs"),
        "inserted code cell missing outputs"
    );
}

#[test]
fn test_notebook_insert_prepend() {
    let (_g, dir) = testdir("nb-prepend");
    let p = write_notebook(&dir, "nb.ipynb", SAMPLE);
    run(json!({"path": p, "edit_mode": "insert", "cell_number": -1, "cell_type": "markdown", "new_source": "top"})).unwrap();
    let cells = read_cells(&p);
    assert!(
        source_of(&cells[0]).contains("top"),
        "prepend should land at index 0: {}",
        source_of(&cells[0])
    );
}

#[test]
fn test_notebook_delete() {
    let (_g, dir) = testdir("nb-delete");
    let p = write_notebook(&dir, "nb.ipynb", SAMPLE);
    run(json!({"path": p, "edit_mode": "delete", "cell_number": 0})).unwrap();
    let cells = read_cells(&p);
    assert_eq!(
        cells.len(),
        1,
        "delete should leave 1 cell, got {}",
        cells.len()
    );
    assert_eq!(cells[0]["id"].to_string(), "\"c1\"", "wrong cell deleted");
}

#[test]
fn test_notebook_preserves_top_level_keys() {
    let (_g, dir) = testdir("nb-roundtrip");
    let p = write_notebook(&dir, "nb.ipynb", SAMPLE);
    run(json!({"path": p, "cell_number": 0, "new_source": "# x"})).unwrap();
    let top = read_top(&p);
    for key in ["metadata", "nbformat", "nbformat_minor"] {
        assert!(
            top.as_object().unwrap().contains_key(key),
            "top-level key {key} lost on round-trip"
        );
    }
}

#[test]
fn test_notebook_errors() {
    let (_g, dir) = testdir("nb-errors");
    let p = write_notebook(&dir, "nb.ipynb", SAMPLE);
    assert!(
        run(json!({"path": p, "cell_number": 9, "new_source": "x"})).is_err(),
        "out-of-range cell_number should error"
    );
    assert!(
        run(json!({"path": p, "cell_id": "nope", "edit_mode": "delete"})).is_err(),
        "unknown cell_id should error"
    );
    assert!(
        run(json!({"path": p, "edit_mode": "insert", "cell_number": 0, "new_source": "x"}))
            .is_err(),
        "insert without cell_type should error"
    );
    assert!(
        run(json!({"path": p, "edit_mode": "bogus"})).is_err(),
        "bad edit_mode should error"
    );
}

#[test]
fn test_notebook_preview_matches_execute() {
    let (_g, dir) = testdir("nb-preview");
    let p = write_notebook(&dir, "nb.ipynb", SAMPLE);
    let args = json!({"path": p, "cell_number": 1, "new_source": "print(99)\n"});
    let change = preview(&args).unwrap();
    run(args).unwrap();
    let persisted = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned();
    assert_eq!(
        change.new_text, persisted,
        "preview NewText != persisted content"
    );
    assert_eq!(change.kind, "modify");
}

#[test]
fn test_notebook_content_alias_single_cell() {
    let (_g, dir) = testdir("nb-alias");
    let one = r#"{"cells":[{"cell_type":"code","id":"a","metadata":{},"execution_count":null,"outputs":[],"source":["print('hi')\n"]}],"metadata":{},"nbformat":4,"nbformat_minor":5}"#;
    let p = write_notebook(&dir, "one.ipynb", one);
    run(json!({"path": p, "content": "print(\"world\")\n"})).unwrap();
    let cells = read_cells(&p);
    assert!(
        source_of(&cells[0]).contains("world"),
        "alias source not applied: {}",
        source_of(&cells[0])
    );
}

#[test]
fn test_notebook_missing_target_multi_cell_requires_number() {
    let (_g, dir) = testdir("nb-target");
    let p = write_notebook(&dir, "nb.ipynb", SAMPLE);
    let err = run(json!({"path": p, "new_source": "x"})).unwrap_err();
    assert!(
        err.to_string().contains("cell_number"),
        "error should name cell_number: {err}"
    );
}

#[test]
fn test_notebook_source_line_array_encoding() {
    let (_g, dir) = testdir("nb-lines");
    let p = write_notebook(&dir, "nb.ipynb", SAMPLE);
    run(json!({"path": p, "cell_number": 1, "new_source": "a\nb\n"})).unwrap();
    let cells = read_cells(&p);
    assert_eq!(
        cells[1]["source"].to_string(),
        "[\"a\\n\",\"b\\n\"]",
        "line-array encoding wrong: {}",
        cells[1]["source"]
    );

    let p2 = write_notebook(&dir, "solo.ipynb", SAMPLE);
    run(json!({"path": p2, "cell_number": 1, "new_source": "solo"})).unwrap();
    assert_eq!(read_cells(&p2)[1]["source"].to_string(), "[\"solo\"]");

    let p3 = write_notebook(&dir, "empty.ipynb", SAMPLE);
    run(json!({"path": p3, "cell_number": 1, "new_source": ""})).unwrap();
    assert_eq!(read_cells(&p3)[1]["source"].to_string(), "[]");
}

#[test]
fn test_notebook_rejects_non_notebook_json() {
    let (_g, dir) = testdir("nb-badjson");
    let p = write_notebook(&dir, "not.ipynb", r#"{"foo": 1}"#);
    let err = run(json!({"path": p, "cell_number": 0, "new_source": "x"})).unwrap_err();
    assert!(
        err.to_string().contains("cells"),
        "non-notebook should name missing cells: {err}"
    );
}

#[test]
fn test_notebook_schema_matches_go() {
    let t = tool();
    assert_eq!(t.name(), "notebook_edit");
    assert_eq!(
        t.description(),
        "Edit one cell of a Jupyter notebook (.ipynb). Target a cell by 0-based cell_number (or cell_id). edit_mode: \"replace\" (default) swaps the cell's source; \"insert\" adds a new cell after cell_number (use -1 to prepend at the top), taking cell_type and new_source; \"delete\" removes the cell. cell_type is \"code\" or \"markdown\" (required for insert). Editing a code cell clears its outputs. Prefer this over edit_file for notebooks — it keeps the JSON valid."
    );
    assert_eq!(
        t.schema(),
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path to the .ipynb notebook."},
                "cell_number": {"type": "integer", "description": "0-based index of the target cell. For insert, the new cell goes after this one (-1 prepends)."},
                "cell_id": {"type": "string", "description": "Target the cell by its id instead of cell_number (replace/delete)."},
                "new_source": {"type": "string", "description": "The cell's new source text (replace/insert)."},
                "cell_type": {"type": "string", "enum": ["code", "markdown"], "description": "Cell type for insert (and optional retype on replace)."},
                "edit_mode": {"type": "string", "enum": ["replace", "insert", "delete"], "description": "replace (default), insert, or delete."}
            },
            "required": ["path"]
        })
    );
    assert!(!t.read_only());
    assert!(reasonix_tools::abi::writes_named_paths(&t));
}

#[test]
fn test_notebook_tool_is_registered_as_writer() {
    let env = reasonix_tools::wiring::WireEnv::new(std::env::temp_dir().to_string_lossy().as_ref());
    let assembled = reasonix_tools::wiring::assembled_tools(&env);
    let names: Vec<&str> = assembled.iter().map(|t| t.name()).collect();
    assert!(
        names.contains(&"notebook_edit"),
        "notebook_edit not assembled: {names:?}"
    );
    let _ = Arc::<NotebookEditTool>::new(NotebookEditTool::default());
}
