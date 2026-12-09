use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::fault::with_fault;
use super::index::{INDEX_FILE, repair_index};
use super::{Error, FactScope, Memory, Store, render, render_index_line};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpmemoryindexrebuild")
        .tempdir_in(base)
        .unwrap()
}

fn fact(name: &str, body: &str) -> Memory {
    Memory {
        name: name.to_owned(),
        description: format!("description for {name}"),
        body: body.into(),
        ..Memory::default()
    }
}

fn save(store: &Store, memory: Memory) -> Memory {
    store.save(memory).unwrap().memory
}

fn index_path(dir: &Path) -> PathBuf {
    dir.join(INDEX_FILE)
}

fn asides(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("MEMORY.md.unreadable-"))
        })
        .collect()
}

fn permission(error: &Error) -> bool {
    error.io_kind() == Some(io::ErrorKind::PermissionDenied)
}

#[test]
fn rebuild_uses_only_the_supplied_snapshot_and_sorted_derived_lines() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let beta = save(&store, fact("beta", "beta body"));
    let alpha = save(&store, fact("alpha", "alpha body"));
    fs::write(
        store.dir.join("gamma.md"),
        render(&fact("gamma", "not in snapshot"), "gamma"),
    )
    .unwrap();
    fs::write(index_path(&store.dir), b"hand-written bytes\n").unwrap();
    let entries = [
        ("beta.md".to_owned(), false),
        ("missing.md".to_owned(), false),
        ("alpha.md".to_owned(), false),
        ("MEMORY.md.unreadable-1".to_owned(), false),
        ("nested.md".to_owned(), true),
    ];

    repair_index(
        &store,
        &store.dir,
        &entries,
        Error::IndexNotRegular {
            path: index_path(&store.dir),
        },
    )
    .unwrap();

    let expected = format!(
        "# Memory\n\n{}\n{}\n",
        render_index_line("alpha", &alpha),
        render_index_line("beta", &beta)
    );
    assert_eq!(
        fs::read_to_string(index_path(&store.dir)).unwrap(),
        expected
    );
    assert_eq!(asides(&store.dir).len(), 1);
    assert_eq!(
        fs::read_to_string(asides(&store.dir)[0].clone()).unwrap(),
        "hand-written bytes\n"
    );
}

#[test]
fn permission_fault_preserves_unreadable_bytes_in_a_non_fact_aside() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let alpha = save(&store, fact("alpha", "body"));
    let original = b"# Memory\n\nMy own note, not a fact.\n";
    fs::write(index_path(&store.dir), original).unwrap();
    let cause = Error::io(
        "read index",
        index_path(&store.dir),
        io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
    );

    repair_index(&store, &store.dir, &[("alpha.md".to_owned(), false)], cause).unwrap();

    let copies = asides(&store.dir);
    assert_eq!(copies.len(), 1);
    assert_eq!(fs::read(copies[0].clone()).unwrap(), original);
    let index = fs::read_to_string(index_path(&store.dir)).unwrap();
    assert!(index.contains(&render_index_line("alpha", &alpha)));
    assert!(!index.contains("My own note"));
    assert_eq!(store.list_all().unwrap().len(), 1);
    assert!(!index.contains("unreadable-"));
}

#[test]
fn nonregular_index_directory_is_preserved_whole() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    save(&store, fact("alpha", "body"));
    let index = index_path(&store.dir);
    fs::remove_file(&index).unwrap();
    fs::create_dir(&index).unwrap();
    fs::write(index.join("hand-written.txt"), b"keep me").unwrap();

    repair_index(
        &store,
        &store.dir,
        &[("alpha.md".to_owned(), false)],
        Error::IndexNotRegular {
            path: index.clone(),
        },
    )
    .unwrap();

    let copies = asides(&store.dir);
    assert_eq!(copies.len(), 1);
    assert!(copies[0].is_dir());
    assert_eq!(
        fs::read(copies[0].join("hand-written.txt")).unwrap(),
        b"keep me"
    );
    assert!(index.is_file());
}

#[test]
fn transient_index_fault_is_returned_without_touching_bytes() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    save(&store, fact("alpha", "body"));
    let index = index_path(&store.dir);
    let original = b"# Memory\n\nMy own note, not a fact.\n";
    fs::write(&index, original).unwrap();
    let cause = Error::io(
        "read index",
        &index,
        io::Error::new(io::ErrorKind::UnexpectedEof, "transient"),
    );

    let error = repair_index(&store, &store.dir, &[], cause).unwrap_err();

    assert_eq!(error.code(), "memory.io");
    assert_eq!(error.io_kind(), Some(io::ErrorKind::UnexpectedEof));
    assert_eq!(fs::read(&index).unwrap(), original);
    assert!(asides(&store.dir).is_empty());
}

#[test]
fn aside_rename_failure_returns_original_cause_and_publishes_nothing() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    save(&store, fact("alpha", "body"));
    let index = index_path(&store.dir);
    let original = b"original index bytes\n";
    fs::write(&index, original).unwrap();
    let cause = Error::io(
        "read index",
        &index,
        io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
    );
    let fault_path = super::paths::safe_join(&store.dir, INDEX_FILE).unwrap();
    let _fault = with_fault(Box::new(move |op, path| {
        (op == "rename" && path == fault_path).then(|| io::Error::from_raw_os_error(54_321))
    }));

    let error =
        repair_index(&store, &store.dir, &[("alpha.md".to_owned(), false)], cause).unwrap_err();

    assert_eq!(error.code(), "memory.io");
    assert_eq!(error.io_kind(), Some(io::ErrorKind::PermissionDenied));
    assert_eq!(fs::read(&index).unwrap(), original);
    assert!(asides(&store.dir).is_empty());
}

#[test]
fn unreadable_and_disappearing_facts_contribute_no_line() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let alpha = save(&store, fact("alpha", "body"));
    save(&store, fact("beta", "body"));
    fs::write(index_path(&store.dir), b"unreadable index").unwrap();
    let denied_path = super::paths::safe_join(&store.dir, "beta.md").unwrap();
    let _fault = with_fault(Box::new(move |op, path| {
        (op == "read-fact" && path == denied_path)
            .then(|| io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
    }));

    repair_index(
        &store,
        &store.dir,
        &[
            ("alpha.md".to_owned(), false),
            ("beta.md".to_owned(), false),
            ("gone.md".to_owned(), false),
        ],
        Error::IndexNotRegular {
            path: index_path(&store.dir),
        },
    )
    .unwrap();

    let index = fs::read_to_string(index_path(&store.dir)).unwrap();
    assert!(index.contains(&render_index_line("alpha", &alpha)));
    assert!(!index.contains("beta.md"), "index={index:?}");
    assert!(!index.contains("gone.md"));
}

#[test]
fn rebuild_defaults_scope_from_the_supplied_directory() {
    let tmp = tempdir();
    let mut store = Store::new(tmp.path().join("project"));
    store.global_dir = tmp.path().join("global");
    let mut memory = fact("alpha", "body");
    memory.scope = None;
    let bytes = String::from_utf8(render(&memory, "alpha"))
        .unwrap()
        .replacen("  scope: project\n", "", 1);
    fs::create_dir_all(&store.global_dir).unwrap();
    fs::write(store.global_dir.join("alpha.md"), &bytes).unwrap();
    fs::write(index_path(&store.global_dir), b"unreadable index").unwrap();

    repair_index(
        &store,
        &store.global_dir,
        &[("alpha.md".to_owned(), false)],
        Error::io(
            "read index",
            index_path(&store.global_dir),
            io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
        ),
    )
    .unwrap();

    let index = fs::read_to_string(index_path(&store.global_dir)).unwrap();
    let mut expected = memory;
    expected.scope = Some(FactScope::Global);
    assert!(
        index.contains(&render_index_line("alpha", &expected)),
        "index={index:?} expected={:?}",
        render_index_line("alpha", &expected)
    );
    assert!(store.read("alpha").unwrap().is_some());
    assert_eq!(
        store.read("alpha").unwrap().unwrap().resolved_scope(),
        FactScope::Global
    );
}

#[test]
fn rebuild_ignores_nonregular_fact_leaves_without_reading_them() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    save(&store, fact("alpha", "body"));
    fs::write(index_path(&store.dir), b"unreadable index").unwrap();
    fs::create_dir(store.dir.join("directory.md")).unwrap();

    repair_index(
        &store,
        &store.dir,
        &[
            ("alpha.md".to_owned(), false),
            ("directory.md".to_owned(), true),
        ],
        Error::IndexNotRegular {
            path: index_path(&store.dir),
        },
    )
    .unwrap();

    assert!(
        !fs::read_to_string(index_path(&store.dir))
            .unwrap()
            .contains("directory.md")
    );
}

#[test]
fn rebuild_refuses_snapshot_names_that_escape_the_store() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    fs::create_dir_all(&store.dir).unwrap();
    let outside = tmp.path().join("outside.md");
    fs::write(
        &outside,
        render(&fact("outside", "outside body"), "outside"),
    )
    .unwrap();
    fs::create_dir(index_path(&store.dir)).unwrap();

    let error = repair_index(
        &store,
        &store.dir,
        &[("../outside.md".to_owned(), false)],
        Error::IndexNotRegular {
            path: index_path(&store.dir),
        },
    )
    .unwrap_err();

    assert_eq!(error.code(), "memory.path_escapes_store");
    assert!(index_path(&store.dir).is_dir());
    assert!(asides(&store.dir).is_empty());
}

#[test]
fn rebuild_does_not_call_the_permission_helper_for_transient_errors() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let index = index_path(&store.dir);
    let cause = Error::io("read index", &index, io::Error::other("transient"));
    assert!(!permission(&cause));
    let error = repair_index(&store, &store.dir, &[], cause).unwrap_err();
    assert_eq!(error.io_kind(), Some(io::ErrorKind::Other));
    assert!(!index.exists());
}
