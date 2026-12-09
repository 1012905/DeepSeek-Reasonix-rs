use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::fault::with_fault;
use super::{Memory, Store, render};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpmemoryrestore")
        .tempdir_in(base)
        .unwrap()
}

fn fact(id: &str, revision: i64, name: &str, body: &str) -> Memory {
    Memory {
        id: id.to_owned(),
        revision,
        name: name.to_owned(),
        description: format!("description for {name}"),
        body: body.into(),
        ..Memory::default()
    }
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "injected restore fault")
}

fn staging(store: &Store, id: &str, stamp: &str, memory: &Memory) -> PathBuf {
    let archive = store.dir.join(".archive");
    fs::create_dir_all(&archive).unwrap();
    let path = archive.join(format!(".restoring-{id}-{stamp}"));
    fs::write(&path, render(memory, &memory.name)).unwrap();
    path
}

#[test]
fn restore_sweep_returns_unpublished_staging_to_its_canonical_archive_path() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let memory = fact("mem-restore", 4, "alpha", "archived bytes");
    let held = staging(&store, &memory.id, "20240102-030405.006", &memory);
    let canonical = store.dir.join(".archive/20240102-030405.006-alpha.md");
    assert!(!canonical.exists());

    let restored = store.restore_archived(&canonical).unwrap();

    assert_eq!(restored.memory.id, memory.id);
    assert_eq!(restored.memory.revision, 5);
    assert_eq!(restored.memory.body, "archived bytes");
    assert_eq!(
        store.read(&memory.id).unwrap().unwrap().body,
        "archived bytes"
    );
    assert!(!held.exists());
    assert!(!canonical.exists());
}

#[test]
fn restore_sweep_removes_staging_when_its_id_is_already_active() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let active = store.save(fact("", 1, "alpha", "active bytes")).unwrap();
    let held = staging(
        &store,
        &active.memory.id,
        "20240102-030405.007",
        &fact(&active.memory.id, 1, "alpha", "archived bytes"),
    );

    let error = store
        .restore_archived(&store.dir.join(".archive/missing.md"))
        .unwrap_err();
    assert_eq!(error.code(), "memory.archive_not_found");
    assert!(!held.exists());
    assert_eq!(
        store.read(&active.memory.id).unwrap().unwrap().body,
        "active bytes"
    );
}

#[test]
fn restore_sweep_ignores_malformed_staging_names() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let archive = store.dir.join(".archive");
    fs::create_dir_all(&archive).unwrap();
    let names = [
        ".restoring-.20240102-030405.008",
        ".restoring-mem-bad-not-a-time",
        ".restoring-mem-20240102-030405.008.md",
        ".restoring-mem-20240102-030405.008-extra",
    ];
    for name in names {
        fs::write(archive.join(name), b"not a fact").unwrap();
    }

    let error = store
        .restore_archived(&archive.join("missing.md"))
        .unwrap_err();
    assert_eq!(error.code(), "memory.archive_not_found");
    for name in names {
        assert_eq!(fs::read(archive.join(name)).unwrap(), b"not a fact");
    }
}

#[test]
fn unreadable_valid_restore_staging_blocks_publication_with_a_typed_error() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let held = staging(
        &store,
        "mem-unreadable",
        "20240102-030405.009",
        &fact("mem-unreadable", 1, "alpha", "archived"),
    );
    let fault_path = held.clone();
    let _fault = with_fault(Box::new(move |op, path| {
        (op == "read-fact" && path == fault_path).then(denied)
    }));

    let error = store
        .restore_archived(&store.dir.join(".archive/missing.md"))
        .unwrap_err();
    assert_eq!(error.code(), "memory.restore_staging_unreadable");
    assert!(held.exists());
    assert!(!store.dir.join("alpha.md").exists());
}

#[test]
fn restore_staging_rename_failure_preserves_the_copy_and_retry_converges() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let held = staging(
        &store,
        "mem-rename",
        "20240102-030405.010",
        &fact("mem-rename", 1, "alpha", "archived"),
    );
    let canonical = store.dir.join(".archive/20240102-030405.010-alpha.md");
    let fault_path = held.clone();
    let _fault = with_fault(Box::new(move |op, path| {
        (op == "rename" && path == fault_path).then(denied)
    }));

    let error = store.restore_archived(&canonical).unwrap_err();
    assert_eq!(error.code(), "memory.io");
    assert!(held.exists());
    assert!(!canonical.exists());
    drop(_fault);

    let restored = store.restore_archived(&canonical).unwrap();
    assert_eq!(restored.memory.id, "mem-rename");
    assert!(!held.exists());
}

#[test]
fn published_restore_staging_removal_failure_is_retryable() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let active = store.save(fact("", 1, "alpha", "active")).unwrap();
    let held = staging(
        &store,
        &active.memory.id,
        "20240102-030405.011",
        &fact(&active.memory.id, 1, "alpha", "archived"),
    );
    let fault_path = held.clone();
    let _fault = with_fault(Box::new(move |op, path| {
        (op == "remove" && path == fault_path).then(denied)
    }));

    let error = store
        .restore_archived(&store.dir.join(".archive/missing.md"))
        .unwrap_err();
    assert_eq!(error.code(), "memory.io");
    assert!(held.exists());
    drop(_fault);

    let error = store
        .restore_archived(&store.dir.join(".archive/missing.md"))
        .unwrap_err();
    assert_eq!(error.code(), "memory.archive_not_found");
    assert!(!held.exists());
}

#[cfg(unix)]
#[test]
fn restore_sweep_removes_published_symlink_staging_without_touching_its_target() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let active = store.save(fact("", 1, "alpha", "active")).unwrap();
    let target = tmp.path().join("outside-archive.md");
    fs::write(&target, b"outside bytes").unwrap();
    let archive = store.dir.join(".archive");
    fs::create_dir_all(&archive).unwrap();
    let held = archive.join(format!(
        ".restoring-{}-20240102-030405.012",
        active.memory.id
    ));
    symlink(&target, &held).unwrap();

    let error = store
        .restore_archived(&archive.join("missing.md"))
        .unwrap_err();

    assert_eq!(error.code(), "memory.archive_not_found");
    assert_eq!(fs::read(&target).unwrap(), b"outside bytes");
    assert!(fs::symlink_metadata(&held).is_err());
}

#[cfg(unix)]
#[test]
fn restore_sweep_rejects_a_symlink_staging_leaf_without_touching_its_target() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let target = tmp.path().join("outside-archive.md");
    fs::write(
        &target,
        render(&fact("mem-link", 1, "alpha", "linked"), "alpha"),
    )
    .unwrap();
    let archive = store.dir.join(".archive");
    fs::create_dir_all(&archive).unwrap();
    let held = archive.join(".restoring-mem-link-20240102-030405.012");
    symlink(&target, &held).unwrap();

    let error = store
        .restore_archived(&archive.join("missing.md"))
        .unwrap_err();
    assert_eq!(error.code(), "memory.artifact_not_regular");
    assert_eq!(
        fs::read(&target).unwrap(),
        render(&fact("mem-link", 1, "alpha", "linked"), "alpha")
    );
    assert!(
        fs::symlink_metadata(&held)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn restore_sweep_runs_before_archive_path_normalization_and_lookup() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    staging(
        &store,
        "mem-order",
        "20240102-030405.013",
        &fact("mem-order", 1, "alpha", "archived"),
    );
    let canonical = store.dir.join(".archive/20240102-030405.013-alpha.md");

    let padded = format!("  {}  ", canonical.display());
    let restored = store
        .restore_archived(std::path::Path::new(&padded))
        .unwrap();
    assert_eq!(
        restored.path,
        super::paths::absolute(&store.dir.join("alpha.md"))
    );
    assert!(canonical.parent().unwrap().is_dir());
}
