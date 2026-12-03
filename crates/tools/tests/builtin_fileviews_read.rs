//! TOOL-054 read-side view capture: read_file feeds the shared [`FileViews`]
//! record on a complete read (Go `captureRead`, fileviews.go:65-95;
//! readfile.go:140), the same record the write tool checks before overwrite.
//! Negative pins: a paged read (non-zero offset) certifies only a partial
//! observation; a drifted on-disk file is refused stale.

#![forbid(unsafe_code)]

use std::sync::Arc;

use reasonix_tools::abi::{CallContext, Tool};
use reasonix_tools::builtin::fileviews::ERR_FILE_NOT_FULLY_SEEN;
use reasonix_tools::builtin::{FileViews, FileViewsHook, ReadFileTool, WriteFileTool};
use serde_json::json;

fn testdir(label: &str) -> (tempfile::TempDir, String) {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
    std::fs::create_dir_all(&base).unwrap();
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(&base)
        .unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    (dir, path)
}

fn reader(dir: &str, views: Option<Arc<dyn FileViewsHook>>) -> ReadFileTool {
    ReadFileTool {
        net_roots: Vec::new(),
        work_dir: dir.to_owned(),
        forbid_roots: Vec::new(),
        read_roots: Vec::new(),
        views,
    }
}

#[test]
fn a_complete_read_feeds_the_shared_record_and_a_drift_is_refused_on_write() {
    let (_g, dir) = testdir("fv-read-whole");
    let path = format!("{dir}{}notes.txt", std::path::MAIN_SEPARATOR);
    std::fs::write(&path, "one\ntwo\n").unwrap();

    let shared: Arc<dyn FileViewsHook> = Arc::new(FileViews::new());

    let read = reader(&dir, Some(shared.clone()));
    read.execute(&CallContext::new(), &json!({"path": "notes.txt"}))
        .unwrap();

    let mut write = WriteFileTool::default().with_views(Some(shared.clone()));
    write.work_dir = dir.clone();
    // One record: the reader and writer hold the same Arc.
    assert!(Arc::ptr_eq(
        read.views.as_ref().expect("reader bound"),
        write.views.as_ref().expect("writer bound")
    ));

    // Drift underneath the agent after the read: the recorded view no longer
    // matches the on-disk current, so the overwrite is refused stale.
    std::fs::write(&path, "changed\n").unwrap();
    let err = write
        .execute(
            &CallContext::new(),
            &json!({"path": "notes.txt", "content": "new\n"}),
        )
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("modified after you last read or wrote it"),
        "drifted overwrite must be refused, got {err}"
    );
}

#[test]
fn a_paged_read_certifies_only_a_partial_observation() {
    let (_g, dir) = testdir("fv-read-partial");
    let path = format!("{dir}{}paged.txt", std::path::MAIN_SEPARATOR);
    std::fs::write(&path, "line one\nline two\nline three\n").unwrap();

    let shared: Arc<dyn FileViewsHook> = Arc::new(FileViews::new());

    let read = reader(&dir, Some(shared.clone()));
    read.execute(
        &CallContext::new(),
        &json!({"path": "paged.txt", "offset": 1}),
    )
    .unwrap();

    let mut write = WriteFileTool::default().with_views(Some(shared));
    write.work_dir = dir.clone();
    let err = write
        .execute(
            &CallContext::new(),
            &json!({"path": "paged.txt", "content": "replaced\n"}),
        )
        .unwrap_err();
    assert!(
        err.to_string().contains(ERR_FILE_NOT_FULLY_SEEN),
        "a non-zero-offset read must not certify the whole file, got {err}"
    );
}
