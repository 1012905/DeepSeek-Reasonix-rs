use std::cell::Cell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::fault::with_fault;
use super::frontmatter::split_legacy;
use super::{Error, FactScope, Memory, SaveOptions, Store};
use tempfile::TempDir;

type FrontmatterCase<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);

fn tempdir() -> TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target/test-tmp");
    fs::create_dir_all(&base).expect("create worktree test temp root");
    tempfile::Builder::new()
        .prefix(".tmpmemoryfault")
        .tempdir_in(&base)
        .expect("create memory test directory")
}

fn store_at(root: &Path) -> Store {
    Store::new(root.join("memory"))
}

fn fact(name: &str, body: &str) -> Memory {
    Memory {
        name: name.to_owned(),
        description: format!("description for {name}"),
        body: body.into(),
        ..Memory::default()
    }
}

fn save(store: &Store, memory: Memory) -> super::SaveResult {
    store
        .save_with_options(memory, SaveOptions::default())
        .expect("save fact")
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "injected memory fault")
}

fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn assert_single_active(store: &Store, id: &str, name: &str, body: &str) {
    let matches = store
        .list_all()
        .expect("list active facts")
        .into_iter()
        .filter(|memory| memory.id == id)
        .collect::<Vec<_>>();
    assert_eq!(
        matches.len(),
        1,
        "one id must have one active file: {matches:?}"
    );
    assert_eq!(matches[0].name, name);
    assert_eq!(matches[0].body, body);
}

fn restore_fixture() -> (TempDir, Store, PathBuf) {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    save(&store, fact("alpha", "body"));
    let archived = store.archive("alpha").expect("archive fact");
    (tmp, store, archived)
}

#[test]
fn parse_memory_uses_go_filename_fallback() {
    assert_eq!(super::parse_memory("alpha.txt", b"body").name, "alpha.txt");
    assert_eq!(
        super::parse_memory("nested/alpha.md", b"body").name,
        "alpha"
    );
    assert_eq!(
        super::parse_memory("nested/alpha.txt", b"body").name,
        "alpha.txt"
    );
    assert_eq!(super::parse_memory(".md", b"body").name, "");
}

#[test]
fn fact_read_error_uses_the_go_basename_stem() {
    let error = super::FactReadError {
        path: PathBuf::from("nested/alpha.txt.md"),
        source: denied(),
    };
    assert_eq!(error.name(), "alpha-txt");
    let dot_md = super::FactReadError {
        path: PathBuf::from(".md"),
        source: denied(),
    };
    assert_eq!(dot_md.name(), "");
}

#[test]
fn dirs_compare_configured_paths_without_normalizing() {
    let store = Store {
        dir: PathBuf::from("memory"),
        global_dir: PathBuf::from("./memory"),
        ..Store::default()
    };
    assert_eq!(
        store.dirs(),
        vec![PathBuf::from("./memory"), PathBuf::from("memory")]
    );
}

#[test]
fn rename_retirement_failure_keeps_one_active_identity() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "v1"));
    let _fault = with_fault(Box::new(|op, path| {
        (op == "rename" && filename(path) == "alpha.md").then(denied)
    }));

    let error = store
        .save_with_options(
            Memory {
                id: first.memory.id.clone(),
                name: "beta".into(),
                description: "renamed".into(),
                body: "v2".into(),
                ..Memory::default()
            },
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .expect_err("retirement failure must be reported");
    assert_eq!(error.code(), "memory.io");
    drop(_fault);

    assert_single_active(&store, &first.memory.id, "alpha", "v1");
    assert!(store.read("beta").expect("read beta").is_none());
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).expect("read index");
    assert!(index.contains("alpha.md"));
    assert!(!index.contains("beta.md"));
}

#[test]
fn rename_index_failure_rolls_back_and_retry_converges() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "v1"));
    let failures = Rc::new(Cell::new(0));
    let seen = Rc::clone(&failures);
    let _fault = with_fault(Box::new(move |op, _| {
        if op == "publish-index" && seen.get() == 0 {
            seen.set(seen.get() + 1);
            Some(denied())
        } else {
            None
        }
    }));
    let error = store
        .save_with_options(
            Memory {
                id: first.memory.id.clone(),
                name: "beta".into(),
                body: "v2".into(),
                ..Memory::default()
            },
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .expect_err("index failure must be reported");
    assert_eq!(error.code(), "memory.io");
    assert_eq!(failures.get(), 1);
    drop(_fault);

    assert_single_active(&store, &first.memory.id, "alpha", "v1");
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).expect("read index");
    assert!(index.contains("alpha.md"));
    assert!(!index.contains("beta.md"));
    let retried = store
        .save_with_options(
            Memory {
                id: first.memory.id,
                name: "beta".into(),
                body: "v2".into(),
                ..Memory::default()
            },
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .expect("retry rename");
    assert_eq!(retried.memory.revision, 2);
    assert_single_active(&store, &retried.memory.id, "beta", "v2");
}

#[test]
fn cross_scope_rename_failure_restores_both_indexes() {
    let tmp = tempdir();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");
    fs::create_dir_all(&store.global_dir).unwrap();
    fs::write(
        store.global_dir.join("MEMORY.md"),
        b"# Memory\n\nHand-written note.\n",
    )
    .unwrap();
    let first = save(&store, fact("project/alpha.md", "v1"));
    let _fault = with_fault(Box::new(|op, path| {
        (op == "rename" && filename(path).starts_with(".staged-")).then(denied)
    }));

    let error = store
        .save_with_options(
            Memory {
                id: first.memory.id.clone(),
                name: "beta".into(),
                scope: Some(FactScope::Global),
                body: "v2".into(),
                ..Memory::default()
            },
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .expect_err("staged publication failure must be reported");
    assert_eq!(error.code(), "memory.io");
    drop(_fault);

    assert_single_active(&store, &first.memory.id, "alpha", "v1");
    assert!(
        store
            .read("global/beta")
            .expect("read global beta")
            .is_none()
    );
    let project = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    let global = fs::read_to_string(store.global_dir.join("MEMORY.md")).unwrap();
    assert!(project.contains("alpha.md"));
    assert!(!project.contains("beta.md"));
    assert!(global.contains("Hand-written note."));
    assert!(!global.contains("beta.md"));
}

#[test]
fn failed_staged_rename_after_snapshot_preserves_old_revision() {
    let tmp = tempdir();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");
    let first = save(&store, fact("alpha", "v1"));
    let _fault = with_fault(Box::new(|op, path| {
        (op == "rename" && filename(path).starts_with(".staged-")).then(denied)
    }));

    let error = store
        .save_with_options(
            Memory {
                id: first.memory.id.clone(),
                name: "beta".into(),
                scope: Some(FactScope::Global),
                body: "v2".into(),
                ..Memory::default()
            },
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .expect_err("staged publication failure must be reported");
    assert_eq!(error.code(), "memory.io");
    drop(_fault);

    assert_single_active(&store, &first.memory.id, "alpha", "v1");
    assert!(
        store
            .read("global/beta")
            .expect("read global beta")
            .is_none()
    );
    let snapshot = store
        .dir
        .join(".revisions")
        .join(&first.memory.id)
        .join("000000001.md");
    assert_eq!(
        store.revisions(&first.memory.id).expect("read revisions")[0].body,
        "v1"
    );
    assert!(snapshot.exists());
}

#[test]
fn committed_rename_survives_retired_cleanup_failure() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "v1"));
    let _fault = with_fault(Box::new(|op, path| {
        (op == "remove" && filename(path).starts_with(".retired-")).then(denied)
    }));

    store
        .save_with_options(
            Memory {
                id: first.memory.id.clone(),
                name: "beta".into(),
                body: "v2".into(),
                ..Memory::default()
            },
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .expect("retired cleanup cannot fail a committed rename");
    drop(_fault);

    assert_single_active(&store, &first.memory.id, "beta", "v2");
    assert!(store.read("alpha").expect("read alpha").is_none());
    let retired = fs::read_dir(&store.dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .filter(|name| name.to_string_lossy().starts_with(".retired-"))
        .count();
    assert_eq!(
        retired, 1,
        "the injected cleanup failure must leave the retired copy"
    );
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(index.contains("beta.md"));
    assert!(!index.contains(".retired-"));
}

#[test]
fn committed_move_finishes_forwards_when_withdrawal_fails() {
    let tmp = tempdir();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");
    fs::create_dir_all(&store.global_dir).unwrap();
    let first = save(&store, fact("project/alpha.md", "v1"));
    let failures = Rc::new(Cell::new(0));
    let seen = Rc::clone(&failures);
    let global_dir = super::paths::absolute(&store.global_dir);
    let _fault = with_fault(Box::new(move |op, path| {
        if op == "publish-index" && path.starts_with(&global_dir) && seen.get() == 0 {
            seen.set(seen.get() + 1);
            Some(denied())
        } else if op == "remove" && filename(path) == "beta.md" {
            Some(denied())
        } else {
            None
        }
    }));

    store
        .save_with_options(
            Memory {
                id: first.memory.id.clone(),
                name: "beta".into(),
                scope: Some(FactScope::Global),
                body: "v2".into(),
                ..Memory::default()
            },
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .expect("the move must finish forwards when withdrawal fails");
    drop(_fault);

    assert_eq!(failures.get(), 1);
    assert_single_active(&store, &first.memory.id, "beta", "v2");
    assert!(
        store
            .read("project/alpha")
            .expect("read old project fact")
            .is_none()
    );
    assert!(
        store
            .read("global/beta")
            .expect("read new global fact")
            .is_some()
    );
    let index = fs::read_to_string(store.global_dir.join("MEMORY.md")).unwrap();
    assert!(index.contains("beta.md"));
}

#[test]
fn failed_withdrawal_preserves_the_repeated_index_failure() {
    let tmp = tempdir();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");
    fs::create_dir_all(&store.global_dir).unwrap();
    let first = save(&store, fact("project/alpha.md", "v1"));
    let publications = Rc::new(Cell::new(0));
    let seen = Rc::clone(&publications);
    let global_dir = super::paths::absolute(&store.global_dir);
    let _fault = with_fault(Box::new(move |op, path| {
        if op == "publish-index" && path.starts_with(&global_dir) {
            seen.set(seen.get() + 1);
            Some(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("index publication {}", seen.get()),
            ))
        } else if op == "remove" && filename(path) == "beta.md" {
            Some(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "withdrawal denied",
            ))
        } else {
            None
        }
    }));

    let error = store
        .save_with_options(
            Memory {
                id: first.memory.id.clone(),
                name: "beta".into(),
                scope: Some(FactScope::Global),
                body: "v2".into(),
                ..Memory::default()
            },
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .expect_err("the failed withdrawal and index retry must both be reported");
    drop(_fault);

    assert_eq!(publications.get(), 2);
    let Error::RollbackRetry {
        operation,
        name,
        rollback,
        retry,
    } = error
    else {
        panic!("the three rollback causes must retain typed identity");
    };
    assert_eq!(operation.code(), "memory.io");
    assert_eq!(name, "beta");
    let Error::Io { source, .. } = *rollback else {
        panic!("withdrawal must retain I/O identity")
    };
    assert_eq!(source.to_string(), "withdrawal denied");
    let Error::Io { source, .. } = *retry else {
        panic!("index retry must retain I/O identity")
    };
    assert_eq!(source.to_string(), "index publication 2");
}

#[test]
fn archive_stat_failure_is_reported_without_trying_suffixes() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "body"));
    let probes = Rc::new(Cell::new(0));
    let seen = Rc::clone(&probes);
    let _fault = with_fault(Box::new(move |op, _| {
        if op == "archive-stat" {
            seen.set(seen.get() + 1);
            Some(denied())
        } else {
            None
        }
    }));

    let error = store
        .archive("alpha")
        .expect_err("archive metadata errors must be reported");
    assert_eq!(error.code(), "memory.io");
    assert_eq!(probes.get(), 1);
    drop(_fault);

    assert_single_active(&store, &first.memory.id, "alpha", "body");
    assert!(store.list_archived().expect("list archives").is_empty());
}

#[test]
fn archive_index_failure_rolls_back_and_retry_converges() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "body"));
    let _fault = with_fault(Box::new(|op, _| (op == "publish-index").then(denied)));

    let error = store
        .archive("alpha")
        .expect_err("archive must report index publication failure");
    assert_eq!(error.code(), "memory.io");
    drop(_fault);

    assert_single_active(&store, &first.memory.id, "alpha", "body");
    assert!(store.list_archived().expect("list archives").is_empty());
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(index.contains("alpha.md"));
    let archived = store.archive("alpha").expect("retry archive");
    assert!(archived.exists());
    assert!(store.read("alpha").expect("read archived name").is_none());
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(!index.contains("alpha.md"));
}

#[test]
fn archive_second_index_read_failure_leaves_fact_active() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "body"));
    let reads = Rc::new(Cell::new(0));
    let seen = Rc::clone(&reads);
    let _fault = with_fault(Box::new(move |op, _| {
        if op == "read-index" {
            seen.set(seen.get() + 1);
            (seen.get() >= 2).then(denied)
        } else {
            None
        }
    }));

    let error = store
        .archive("alpha")
        .expect_err("index read failure after the move must be reported");
    assert_eq!(error.code(), "memory.io");
    assert_eq!(reads.get(), 2);
    drop(_fault);

    assert_single_active(&store, &first.memory.id, "alpha", "body");
    assert!(store.list_archived().expect("list archives").is_empty());
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(index.contains("alpha.md"));
}

#[test]
fn archive_stable_id_repairs_stale_index_but_legacy_name_does_not_claim_history() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "body"));
    let active = store.read("alpha").unwrap().unwrap();
    let archive_dir = store.dir.join(".archive");
    fs::create_dir_all(&archive_dir).unwrap();
    let moved = archive_dir.join("20260101-000000.000-alpha.md");
    fs::rename(&first.path, &moved).unwrap();

    let legacy = store.archive("alpha").expect("archive absent legacy name");
    assert_eq!(legacy, PathBuf::new());
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(!index.contains("alpha.md"));
    fs::remove_file(store.dir.join("MEMORY.md")).unwrap();
    fs::write(
        store.dir.join("MEMORY.md"),
        "- [alpha](alpha.md) — [project/project] stale\n",
    )
    .unwrap();

    let repaired = store
        .archive(&active.id)
        .expect("stable id repairs stale index");
    assert_eq!(repaired, moved);
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(!index.contains("alpha.md"));
}

#[test]
fn archive_stable_id_without_stale_line_reports_nothing() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "body"));
    let active = store.read("alpha").unwrap().unwrap();
    let archive_dir = store.dir.join(".archive");
    fs::create_dir_all(&archive_dir).unwrap();
    let moved = archive_dir.join("20260101-000000.000-alpha.md");
    fs::rename(&first.path, &moved).unwrap();
    fs::write(store.dir.join("MEMORY.md"), b"# Memory\n").unwrap();

    assert_eq!(
        store.archive(&active.id).expect("archive stable id"),
        PathBuf::new()
    );
    assert!(moved.exists());
}

#[test]
fn archived_stable_id_repair_surfaces_index_flush_failure() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "body"));
    let active = store.read("alpha").unwrap().unwrap();
    let archive_dir = store.dir.join(".archive");
    fs::create_dir_all(&archive_dir).unwrap();
    fs::rename(
        &first.path,
        archive_dir.join("20260101-000000.000-alpha.md"),
    )
    .unwrap();
    let _fault = with_fault(Box::new(|op, _| (op == "publish-index").then(denied)));

    let error = store
        .archive(&active.id)
        .expect_err("repair must surface index flush failure");
    assert_eq!(error.code(), "memory.io");
}

#[test]
fn restore_index_failure_leaves_no_double_identity_and_retry_succeeds() {
    let (_tmp, store, archived) = restore_fixture();
    let failures = Rc::new(Cell::new(0));
    let seen = Rc::clone(&failures);
    let _fault = with_fault(Box::new(move |op, _| {
        if op == "publish-index" && seen.get() == 0 {
            seen.set(seen.get() + 1);
            Some(denied())
        } else {
            None
        }
    }));

    let error = store
        .restore_archived(&archived)
        .expect_err("restore must report index failure");
    assert_eq!(error.code(), "memory.io");
    assert_eq!(failures.get(), 1);
    drop(_fault);

    assert!(store.read("alpha").expect("read active alpha").is_none());
    assert!(archived.exists());
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(!index.contains("alpha.md"));
    store.restore_archived(&archived).expect("retry restore");
    assert_single_active(
        &store,
        &store.read("alpha").unwrap().unwrap().id,
        "alpha",
        "body",
    );
    assert!(!archived.exists());
}

#[test]
fn restore_staging_removal_failure_rolls_back_and_retry_succeeds() {
    let (_tmp, store, archived) = restore_fixture();
    let _fault = with_fault(Box::new(|op, path| {
        (op == "remove" && filename(path).starts_with(".restoring-")).then(denied)
    }));

    let error = store
        .restore_archived(&archived)
        .expect_err("staging removal failure must be reported");
    assert_eq!(error.code(), "memory.io");
    drop(_fault);

    assert!(store.read("alpha").expect("read active alpha").is_none());
    assert!(archived.exists());
    store.restore_archived(&archived).expect("retry restore");
    assert!(store.read("alpha").expect("read restored alpha").is_some());
    assert!(!archived.exists());
}

#[test]
fn restore_double_index_failure_converges_on_retry() {
    let (_tmp, store, archived) = restore_fixture();
    let _fault = with_fault(Box::new(|op, _| (op == "publish-index").then(denied)));

    let error = store
        .restore_archived(&archived)
        .expect_err("restore must report repeated index failures");
    assert_eq!(error.code(), "memory.io");
    drop(_fault);

    assert!(store.read("alpha").expect("read active alpha").is_none());
    assert!(archived.exists());
    store.restore_archived(&archived).expect("retry restore");
    let active = store.read("alpha").expect("read restored alpha").unwrap();
    assert_single_active(&store, &active.id, "alpha", "body");
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert_eq!(index.matches("alpha.md").count(), 1);
}

#[test]
fn revisions_skip_a_fact_that_disappears_after_enumeration() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "v1"));
    for body in ["v2", "v3"] {
        save(
            &store,
            Memory {
                id: first.memory.id.clone(),
                name: "alpha".into(),
                body: body.into(),
                ..Memory::default()
            },
        );
    }
    let vanished = store
        .dir
        .join(".revisions")
        .join(&first.memory.id)
        .join("000000001.md");
    let target = super::paths::absolute(&vanished);
    let _fault = with_fault(Box::new(move |op, path| {
        if op == "read-fact" && super::paths::absolute(path) == target {
            fs::remove_file(path).unwrap();
            Some(io::Error::new(io::ErrorKind::NotFound, "vanished revision"))
        } else {
            None
        }
    }));

    let revisions = store.revisions(&first.memory.id).expect("list revisions");
    assert_eq!(revisions.len(), 1);
    assert_eq!(revisions[0].revision, 2);
    assert_eq!(revisions[0].body, "v2");
}

#[test]
fn restore_ignores_a_revision_that_disappears_while_computing_the_maximum() {
    let (_tmp, store, archived) = restore_fixture();
    let active = fs::read_to_string(&archived).unwrap();
    let mut memory = super::read::parse_memory("alpha.md", active.as_bytes());
    memory.revision = 7;
    let id = memory.id.clone();
    let revision_dir = store.dir.join(".revisions").join(&id);
    fs::create_dir_all(&revision_dir).unwrap();
    let vanished = revision_dir.join("000000007.md");
    fs::write(&vanished, super::render::render(&memory, &memory.name)).unwrap();
    let target = super::paths::absolute(&vanished);
    let _fault = with_fault(Box::new(move |op, path| {
        if op == "read-fact" && super::paths::absolute(path) == target {
            fs::remove_file(path).unwrap();
            Some(io::Error::new(io::ErrorKind::NotFound, "vanished revision"))
        } else {
            None
        }
    }));

    let restored = store.restore_archived(&archived).expect("restore archive");
    assert_eq!(restored.memory.revision, 2);
}

#[test]
fn archived_lookup_skips_an_exact_file_that_disappears_after_enumeration() {
    let (_tmp, store, archived) = restore_fixture();
    let target = super::paths::absolute(&archived);
    let _fault = with_fault(Box::new(move |op, path| {
        if op == "read-fact" && super::paths::absolute(path) == target {
            fs::remove_file(path).unwrap();
            Some(io::Error::new(io::ErrorKind::NotFound, "vanished archive"))
        } else {
            None
        }
    }));

    let (memory, base, found) =
        super::read::find_archived_by_path(&store, &archived).expect("scan archive");
    assert!(!found);
    assert_eq!(memory, Memory::default());
    assert!(base.as_os_str().is_empty());
}

#[test]
fn whitespace_only_directories_are_skipped_by_directory_scans() {
    let store = Store {
        dir: PathBuf::from("   "),
        ..Store::default()
    };
    let _fault = with_fault(Box::new(|op, _| {
        (op == "read-dir").then(|| io::Error::new(io::ErrorKind::PermissionDenied, "scanned"))
    }));

    assert!(
        !super::read::find_active_in_dir(&store.dir, "alpha", FactScope::Project)
            .expect("skip blank directory")
            .2
    );
    assert!(
        super::read::list_active(&store, &super::model::ListFilter::default())
            .expect("skip blank directory")
            .facts
            .is_empty()
    );
    assert!(
        !super::read::find_archived_by_path(&store, Path::new("missing.md"))
            .expect("skip blank directory")
            .2
    );
    assert_eq!(
        super::read::max_known_revision(&store, "legacy-id").expect("skip blank directory"),
        0
    );
}

#[test]
fn archive_flushes_stale_index_when_root_disappears() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    fs::write(
        store.dir.join("MEMORY.md"),
        "# Memory\n\n- [alpha](alpha.md) — stale\n".as_bytes(),
    )
    .unwrap();
    let root = super::paths::absolute(&store.dir);
    let _fault = with_fault(Box::new(move |op, path| {
        if op == "open-root" && super::paths::absolute(path) == root {
            fs::remove_dir_all(path).unwrap();
            Some(io::Error::new(io::ErrorKind::NotFound, "vanished root"))
        } else {
            None
        }
    }));

    assert!(store.archive("alpha").unwrap().as_os_str().is_empty());
    assert_eq!(
        fs::read(store.dir.join("MEMORY.md")).unwrap(),
        Vec::<u8>::new()
    );
}

#[test]
fn legacy_frontmatter_flow_and_argument_hint_match_go() {
    let (fields, body) = split_legacy(
        "---\nargument-hint: [\"--mode fast\", '--strict', plain]\nmetadata: {type: user, scope: global}\nduplicate: first\nduplicate: last\n---\nbody"
        .as_bytes(),
    );
    assert_eq!(
        fields.get("argument-hint").map(String::as_str),
        Some("[--mode fast, --strict, plain]")
    );
    assert_eq!(fields.get("type").map(String::as_str), Some("user"));
    assert_eq!(fields.get("scope").map(String::as_str), Some("global"));
    assert_eq!(fields.get("duplicate").map(String::as_str), Some("last"));
    assert_eq!(body.as_slice(), b"body");
}

#[test]
fn legacy_frontmatter_yaml_nodes_match_go() {
    let cases: &[FrontmatterCase<'_>] = &[
        (
            "lexical scalars",
            "---\nleading: 001\nboolean: yes\ntimestamp: 2026-11-28T12:34:56Z\n---\nbody",
            &[
                ("leading", "001"),
                ("boolean", "yes"),
                ("timestamp", "2026-11-28T12:34:56Z"),
            ],
        ),
        (
            "tags and aliases",
            "---\ntyped: !!str 001\ndefaults: &defaults\n  type: user\ncopy: *defaults\n---\nbody",
            &[("typed", "001"), ("type", "user"), ("copy", "defaults")],
        ),
        (
            "block scalars",
            "---\nliteral: |-\n  first\n  second\nfolded: >-\n  first\n  second\n---\nbody",
            &[("literal", "first\nsecond"), ("folded", "first second")],
        ),
        (
            "multiline flow",
            "---\nvalues: [one,\n  two, {kind: review}]\n---\nbody",
            &[("values", "one, two")],
        ),
        (
            "explicit key",
            "---\n? kind\n: review\n---\nbody",
            &[("kind", "review")],
        ),
    ];
    for &(label, input, expected) in cases {
        let (fields, body) = split_legacy(input.as_bytes());
        assert_eq!(body.as_slice(), b"body", "{label}: body");
        for &(key, value) in expected {
            assert_eq!(
                fields.get(key).map(String::as_str),
                Some(value),
                "{label}: {key}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn archive_reports_a_symlink_loop_as_a_fact_read_error() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    symlink("alpha.md", store.dir.join("alpha.md")).unwrap();

    let error = store
        .archive("alpha")
        .expect_err("a symlink loop is not absence");
    assert_eq!(error.code(), "memory.fact_read");
}

#[cfg(unix)]
#[test]
fn archive_rejects_symlinked_archive_parent_without_touching_target() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "body"));
    let external = tmp.path().join("external");
    fs::create_dir(&external).unwrap();
    symlink(&external, store.dir.join(".archive")).unwrap();

    assert!(store.archive("alpha").is_err());
    assert_single_active(&store, &first.memory.id, "alpha", "body");
    assert!(fs::read_dir(&external).unwrap().next().is_none());
}

#[cfg(unix)]
#[test]
fn archive_repairs_owner_write_before_retrying_rename() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "body"));
    let archive_dir = store.dir.join(".archive");
    fs::create_dir(&archive_dir).unwrap();
    fs::set_permissions(&first.path, fs::Permissions::from_mode(0o400)).unwrap();
    fs::set_permissions(&store.dir, fs::Permissions::from_mode(0o500)).unwrap();
    fs::set_permissions(&archive_dir, fs::Permissions::from_mode(0o500)).unwrap();

    let result = store.archive("alpha");
    fs::set_permissions(&store.dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&archive_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let archived = result.expect("archive retries after repairing owner write");
    assert_eq!(
        fs::metadata(&archived).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&store.dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&archive_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[cfg(unix)]
#[test]
fn save_leaves_existing_directory_permissions_unchanged() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    fs::set_permissions(&store.dir, fs::Permissions::from_mode(0o700)).unwrap();
    save(&store, fact("alpha", "body"));
    assert_eq!(
        fs::metadata(&store.dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn typed_rollback_error_preserves_operation_identity() {
    let operation = Error::RevisionConflict {
        expected: 1,
        found: 2,
    };
    let rollback = Error::io("rollback", Path::new("fact.md"), denied());
    let error = Error::rollback(
        operation,
        super::error::RollbackContext::SavedWithdrawal {
            name: "alpha".to_owned(),
        },
        rollback,
    );
    assert_eq!(error.code(), "memory.revision_conflict");
}

#[test]
fn legacy_frontmatter_matches_go_compatibility_corpus() {
    let cases: &[FrontmatterCase<'_>] = &[
        ("", "", &[]),
        ("no fence at all\n", "no fence at all\n", &[]),
        ("---\nunclosed\n", "---\nunclosed\n", &[]),
        (
            "---\nname: first\nname: second\n---\nbody\n",
            "body\n",
            &[("name", "second")],
        ),
        (
            "---\nempty:\nblank: \"\"\nzero: 0\nflag: true\n---\nb",
            "b",
            &[("zero", "0"), ("flag", "true")],
        ),
        (
            "---\nlist:\n  - {k: v}\n  - plain\n---\nb",
            "b",
            &[("list", "plain")],
        ),
        ("---\nmap: {}\nseq: []\n---\nb", "b", &[]),
        (
            "---\n\"delivery.review-report\": security\n---\nb",
            "b",
            &[("delivery.review-report", "security")],
        ),
        (
            "---\ndelivery:\n  review-report: security\n---\nb",
            "b",
            &[("review-report", "security")],
        ),
        (
            "---\n  SPACED  :   Value  \n---\nb",
            "b",
            &[("spaced", "Value")],
        ),
        ("---\n- not a mapping\n---\nb", "b", &[]),
        ("---\n: novalue\n---\nb", "b", &[]),
        (
            "---\r\nname: crlf\r\n---\r\nbody\r\n",
            "body\n",
            &[("name", "crlf")],
        ),
        ("---\n: broken: [yaml\n---\nb", "b", &[]),
    ];
    for &(input, body, expected) in cases {
        let (fields, actual_body) = split_legacy(input.as_bytes());
        assert_eq!(
            actual_body.as_slice(),
            body.as_bytes(),
            "body for {input:?}"
        );
        assert_eq!(fields.len(), expected.len(), "fields for {input:?}");
        for &(key, value) in expected {
            assert_eq!(
                fields.get(key).map(String::as_str),
                Some(value),
                "{input:?}: {key}"
            );
        }
    }
}

#[test]
fn byte_body_trimming_preserves_go_rune_boundaries() {
    use super::model::{MemoryBody, trim_go_space_bytes};

    let cases: &[(&[u8], &[u8])] = &[
        (b"", b""),
        (b" \t\r\n", b""),
        (b"---\n", b"---"),
        (b" \xff \t", b"\xff"),
        ("\u{200b}\u{ff}".as_bytes(), "\u{200b}\u{ff}".as_bytes()),
        (
            "\u{1f642} body \u{85}".as_bytes(),
            "\u{1f642} body".as_bytes(),
        ),
    ];
    for &(input, expected) in cases {
        assert_eq!(trim_go_space_bytes(input), expected, "trim {input:?}");
        assert_eq!(MemoryBody::from(input).trimmed(), expected);
    }
    let mut unicode_invalid = "\u{a0}\u{3000}".as_bytes().to_vec();
    unicode_invalid.extend_from_slice(b"\xffbody\xfe");
    unicode_invalid.extend_from_slice("\u{2003}\n".as_bytes());
    assert_eq!(trim_go_space_bytes(&unicode_invalid), b"\xffbody\xfe");
}

#[test]
fn byte_body_rune_count_treats_each_invalid_byte_as_one_rune() {
    let cases: &[(&[u8], usize)] = &[
        (b"", 0),
        (b" \xff \t", 1),
        ("\u{a0}X\u{1f642}\u{3000}".as_bytes(), 2),
        (b"\xff\xfe\xc0\xaf\xe2\x82", 6),
    ];
    for &(input, expected) in cases {
        assert_eq!(
            super::model::MemoryBody::from(input).trimmed_rune_count(),
            expected,
            "count {input:?}"
        );
    }
    assert_eq!(
        super::model::MemoryBody::from(b"a\xffb\xf0\x9f\x99\x82c".as_slice()).trimmed_rune_count(),
        5
    );
}

#[test]
fn one_line_bytes_collapses_unicode_space_without_losing_invalid_bytes() {
    let mut input = "\u{3000}".as_bytes().to_vec();
    input.extend_from_slice(b"\xff \t");
    input.extend_from_slice("\u{a0}body".as_bytes());
    input.extend_from_slice(b"\xfe\nend \t");
    assert_eq!(super::model::one_line_bytes(&input), b"\xff body\xfe end");
}

#[test]
fn rollback_diagnostics_match_go_context() {
    let cases = [
        (
            super::error::RollbackContext::SavedWithdrawal {
                name: "alpha".to_owned(),
            },
            "and the saved \"alpha\" could not be withdrawn",
        ),
        (
            super::error::RollbackContext::RetiredRestore {
                name: "alpha".to_owned(),
            },
            "and the retired \"alpha\" could not be put back",
        ),
        (
            super::error::RollbackContext::IndexRestore {
                name: "alpha".to_owned(),
            },
            "and \"alpha\" could not be restored in the index",
        ),
        (
            super::error::RollbackContext::ArchiveRollback {
                name: "alpha".to_owned(),
            },
            "and \"alpha\" could not be moved back out of the archive",
        ),
        (
            super::error::RollbackContext::ArchivePutBack,
            "and the archived copy could not be put back",
        ),
        (
            super::error::RollbackContext::RestoredWithdrawal {
                name: "alpha".to_owned(),
            },
            "and the restored \"alpha\" could not be withdrawn",
        ),
        (
            super::error::RollbackContext::IndexCleanup,
            "and the index could not be cleaned",
        ),
    ];
    for (context, clause) in cases {
        let error = Error::rollback(
            Error::RevisionConflict {
                expected: 1,
                found: 2,
            },
            context,
            Error::io("rollback", Path::new("fact.md"), denied()),
        );
        assert_eq!(
            error.to_string(),
            format!(
                "memory revision conflict: expected 1, found 2 ({clause}: rollback fact.md: {})",
                denied()
            )
        );
    }
}
