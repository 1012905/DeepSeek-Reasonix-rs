use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::DateTime;
use serde_json::Value;

use super::fault::with_fault;
use super::migration_backup::valid_backup_name;
use super::{Error, FactScope, Memory, MigrationReport, Store, render};

const LEGACY: &[u8] = b"---\r\nname: Legacy Fact\r\ndescription:    old file\r\nunknown_key: [keep, this]\r\nmetadata:\r\n  type: project\r\n---\r\n\r\nlegacy body  \r\n\xfftail\r\n";

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpmemorymigration")
        .tempdir_in(base)
        .unwrap()
}

fn store_at(root: &Path) -> Store {
    let mut store = Store::new(root.join("memory"));
    store.global_dir = root.join("global");
    store
}

fn write_fact(dir: &Path, name: &str, bytes: &[u8]) {
    fs::create_dir_all(dir).unwrap();
    if let Some(parent) = Path::new(name).parent() {
        fs::create_dir_all(dir.join(parent)).unwrap();
    }
    fs::write(dir.join(name), bytes).unwrap();
}

fn backup(dir: &Path, name: &str) -> PathBuf {
    dir.join(".migration-backup").join(name)
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "injected migration fault")
}

fn failure(error: Error) -> (MigrationReport, Error) {
    match error {
        Error::Migration { report, source } => (*report, *source),
        other => panic!("expected a migration failure carrying its report: {other:?}"),
    }
}

fn active_memory(path: &Path) -> Memory {
    super::parse_memory(
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(""),
        &fs::read(path).unwrap(),
    )
}

fn assert_no_atomic_temps(dir: &Path) {
    let leftovers = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().starts_with(".atomic-"))
        .collect::<Vec<_>>();
    assert!(
        leftovers.is_empty(),
        "leftover migration temps: {leftovers:?}"
    );
}

#[test]
fn migration_backup_preserves_exact_legacy_bytes_and_manifest() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    write_fact(&store.global_dir, "original-name.md", LEGACY);
    write_fact(&store.dir, "original-name.md", LEGACY);

    let report = store.migrate_v2_with_version("  2.4.1  ").unwrap();

    assert_eq!(report.migrated, 2);
    assert!(report.unreadable.is_empty());
    for (dir, scope) in [
        (&store.global_dir, FactScope::Global),
        (&store.dir, FactScope::Project),
    ] {
        assert_eq!(fs::read(backup(dir, "original-name.md")).unwrap(), LEGACY);
        let active = active_memory(&dir.join("original-name.md"));
        assert_eq!(active.name, "legacy-fact");
        assert_eq!(active.revision, 1);
        assert_eq!(active.scope, Some(scope));
        assert!(!active.id.is_empty());
        assert!(!dir.join(".revisions").exists());

        let manifest = fs::read_to_string(backup(dir, "manifest.json")).unwrap();
        assert!(manifest.ends_with('\n'));
        assert!(manifest.contains("\n  \"migrated_at\": "));
        assert!(manifest.contains("\n  \"app_version\": \"2.4.1\"\n"));
        let value: Value = serde_json::from_str(&manifest).unwrap();
        let migrated_at = value["migrated_at"].as_str().unwrap();
        assert!(migrated_at.ends_with('Z'));
        assert!(DateTime::parse_from_rfc3339(migrated_at).is_ok());
        assert_eq!(value["app_version"], "2.4.1");
        assert_no_atomic_temps(&dir.join(".migration-backup"));
    }
}

#[test]
fn migration_backup_is_idempotent_and_never_replaces_first_copy() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    write_fact(&store.dir, "original-name.md", LEGACY);

    assert_eq!(store.migrate_v2().unwrap().migrated, 1);
    let first_manifest = fs::read(backup(&store.dir, "manifest.json")).unwrap();
    let first_fact = fs::read(backup(&store.dir, "original-name.md")).unwrap();
    let first_active = fs::read(store.dir.join("original-name.md")).unwrap();
    let manifest: Value = serde_json::from_slice(&first_manifest).unwrap();
    assert_eq!(manifest["app_version"], "dev");

    let second = store.migrate_v2_with_version("later").unwrap();
    assert_eq!(second.migrated, 0);
    assert_eq!(
        fs::read(backup(&store.dir, "manifest.json")).unwrap(),
        first_manifest
    );
    assert_eq!(
        fs::read(backup(&store.dir, "original-name.md")).unwrap(),
        first_fact
    );
    assert_eq!(
        fs::read(store.dir.join("original-name.md")).unwrap(),
        first_active
    );
}

#[test]
fn migration_backup_obstruction_returns_typed_error_without_rewriting_fact() {
    for obstruction in ["root", "manifest", "fact"] {
        let tmp = tempdir();
        let store = store_at(tmp.path());
        write_fact(&store.dir, "original-name.md", LEGACY);
        let backup_dir = store.dir.join(".migration-backup");
        match obstruction {
            "root" => fs::write(&backup_dir, b"not a directory").unwrap(),
            "manifest" => {
                fs::create_dir_all(&backup_dir).unwrap();
                fs::create_dir(backup(&store.dir, "manifest.json")).unwrap();
            }
            "fact" => {
                fs::create_dir_all(backup(&store.dir, "original-name.md")).unwrap();
            }
            _ => unreachable!(),
        }

        let error = store.migrate_v2().unwrap_err();
        assert_eq!(error.code(), "memory.migration_backup", "{obstruction}");
        let (report, cause) = failure(error);
        assert_eq!(report.migrated, 0);
        let Error::MigrationBackup(backup_error) = cause else {
            panic!("missing typed backup error for {obstruction}: {cause:?}");
        };
        assert_eq!(backup_error.path, PathBuf::from("original-name.md"));
        assert!(
            backup_error.source.kind() == io::ErrorKind::InvalidInput
                || backup_error.source.kind() == io::ErrorKind::NotADirectory
        );
        let source_kind = backup_error.source.kind();
        assert_eq!(
            Error::MigrationBackup(backup_error).into_io().kind(),
            source_kind
        );
        assert_eq!(
            fs::read(store.dir.join("original-name.md")).unwrap(),
            LEGACY
        );
    }
}

#[test]
fn migration_backup_rejects_empty_dot_dot_separator_and_nul_names() {
    for name in ["", ".", "..", "a/b", "a\\b", "a\0b"] {
        assert!(
            !valid_backup_name(name),
            "accepted hostile backup name {name:?}"
        );
    }
    for name in ["fact.md", ".hidden.md", "a..b.md", "事実.md"] {
        assert!(
            valid_backup_name(name),
            "rejected local backup name {name:?}"
        );
    }
}

#[test]
fn migrate_v2_reports_sorted_unreadable_and_repairs_stale_index() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    write_fact(&store.global_dir, "zeta.md", LEGACY);
    write_fact(&store.dir, "alpha.md", LEGACY);
    let current = Memory {
        id: "current-id".to_owned(),
        revision: 2,
        name: "current".to_owned(),
        scope: Some(FactScope::Project),
        ..Memory::default()
    };
    write_fact(&store.dir, "current.md", &render(&current, "current"));
    fs::create_dir(store.dir.join("MEMORY.md")).unwrap();
    fs::write(store.dir.join("MEMORY.md/stale.txt"), b"stale index").unwrap();
    let alpha = super::paths::safe_join(&store.dir, "alpha.md").unwrap();
    let zeta = super::paths::safe_join(&store.global_dir, "zeta.md").unwrap();
    let _fault = with_fault(Box::new(move |op, path| {
        (op == "read-fact" && (path == alpha || path == zeta)).then(denied)
    }));

    let report = store.migrate_v2().unwrap();

    assert_eq!(report.migrated, 0);
    assert_eq!(report.unreadable, vec!["alpha.md", "zeta.md"]);
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(index.contains("current.md"));
    assert!(!index.contains("alpha.md"));
    assert!(!index.contains("zeta.md"));
    assert!(!index.contains("stale"));
    assert_eq!(fs::read(store.dir.join("alpha.md")).unwrap(), LEGACY);
    assert_eq!(fs::read(store.global_dir.join("zeta.md")).unwrap(), LEGACY);
}

#[test]
fn migrate_v2_retry_after_index_failure_converges() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    write_fact(&store.dir, "original-name.md", LEGACY);
    let failures = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = std::rc::Rc::clone(&failures);
    let _fault = with_fault(Box::new(move |op, _| {
        if op == "publish-index" && seen.get() == 0 {
            seen.set(1);
            Some(denied())
        } else {
            None
        }
    }));

    let error = store.migrate_v2().unwrap_err();
    let (report, cause) = failure(error);
    assert_eq!(report.migrated, 0);
    assert_eq!(cause.code(), "memory.io");
    assert_eq!(
        fs::read(backup(&store.dir, "original-name.md")).unwrap(),
        LEGACY
    );
    let interrupted = fs::read(store.dir.join("original-name.md")).unwrap();
    assert_ne!(interrupted, LEGACY);
    assert_eq!(
        active_memory(&store.dir.join("original-name.md")).revision,
        1
    );
    drop(_fault);

    let retry = store.migrate_v2().unwrap();
    assert_eq!(retry.migrated, 0);
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(index.contains("legacy-fact.md"));
    assert_eq!(
        fs::read(store.dir.join("original-name.md")).unwrap(),
        interrupted
    );
    assert_eq!(store.migrate_v2().unwrap().migrated, 0);
}

#[test]
fn migration_backup_survives_crash_before_rewrite_and_keeps_first_source() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let fact = super::paths::safe_join(&store.dir, "original-name.md").unwrap();
    write_fact(&store.dir, "original-name.md", LEGACY);
    let fault_fact = fact.clone();
    let _fault = with_fault(Box::new(move |op, path| {
        (op == "rewrite-fact" && path == fault_fact).then(denied)
    }));

    let error = store.migrate_v2().unwrap_err();
    let (report, _) = failure(error);
    assert_eq!(report.migrated, 0);
    assert_eq!(fs::read(&fact).unwrap(), LEGACY);
    assert_eq!(
        fs::read(backup(&store.dir, "original-name.md")).unwrap(),
        LEGACY
    );
    drop(_fault);

    let edited = b"---\nname: Edited Source\n---\n\nnew source\n";
    fs::write(&fact, edited).unwrap();
    assert_eq!(store.migrate_v2_with_version("retry").unwrap().migrated, 1);
    assert_eq!(
        fs::read(backup(&store.dir, "original-name.md")).unwrap(),
        LEGACY
    );
    assert_eq!(active_memory(&fact).name, "edited-source");
}

#[test]
fn migration_second_read_failure_skips_without_backup_or_rewrite() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let fact = super::paths::safe_join(&store.dir, "original-name.md").unwrap();
    write_fact(&store.dir, "original-name.md", LEGACY);
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = std::rc::Rc::clone(&reads);
    let fault_fact = fact.clone();
    let _fault = with_fault(Box::new(move |op, path| {
        if op == "read-fact" && path == fault_fact {
            seen.set(seen.get() + 1);
            (seen.get() == 2).then(denied)
        } else {
            None
        }
    }));

    let report = store.migrate_v2().unwrap();

    assert_eq!(reads.get(), 2);
    assert_eq!(report.migrated, 0);
    assert!(report.unreadable.is_empty());
    assert_eq!(fs::read(&fact).unwrap(), LEGACY);
    assert!(!store.dir.join(".migration-backup").exists());
}

#[test]
fn migration_second_read_uses_current_bytes_and_backup_keeps_first_read() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let fact = super::paths::safe_join(&store.dir, "original-name.md").unwrap();
    write_fact(&store.dir, "original-name.md", LEGACY);
    let edited = b"---\nname: Edited Source\n---\n\nnew source\n";
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = std::rc::Rc::clone(&reads);
    let fault_fact = fact.clone();
    let _fault = with_fault(Box::new(move |op, path| {
        if op == "read-fact" && path == fault_fact {
            seen.set(seen.get() + 1);
            if seen.get() == 2 {
                fs::write(&fault_fact, edited).unwrap();
            }
        }
        None
    }));

    let report = store.migrate_v2().unwrap();

    assert_eq!(reads.get(), 2);
    assert_eq!(report.migrated, 1);
    assert_eq!(
        fs::read(backup(&store.dir, "original-name.md")).unwrap(),
        LEGACY
    );
    let active = active_memory(&fact);
    assert_eq!(active.name, "edited-source");
    assert_eq!(active.body, "new source");
}

#[test]
fn migration_backup_link_failure_removes_temporary_file() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    write_fact(&store.dir, "original-name.md", LEGACY);
    let _fault = with_fault(Box::new(|op, _| (op == "backup-link").then(denied)));

    let error = store.migrate_v2().unwrap_err();

    assert_eq!(error.code(), "memory.migration_backup");
    assert_eq!(
        fs::read(store.dir.join("original-name.md")).unwrap(),
        LEGACY
    );
    assert_no_atomic_temps(&store.dir.join(".migration-backup"));
}

#[test]
fn migration_skips_directories_index_and_non_markdown_files() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    write_fact(&store.dir, "original-name.md", LEGACY);
    write_fact(&store.dir, "notes.txt", LEGACY);
    write_fact(&store.dir, "nested.md/inside.md", LEGACY);
    fs::write(
        store.dir.join("MEMORY.md"),
        b"# Memory\n\nhand-written note\n",
    )
    .unwrap();

    let report = store.migrate_v2().unwrap();

    assert_eq!(report.migrated, 1);
    assert!(report.unreadable.is_empty());
    assert!(backup(&store.dir, "original-name.md").is_file());
    for skipped in ["notes.txt", "nested.md", "MEMORY.md"] {
        assert!(!backup(&store.dir, skipped).exists());
    }
    assert!(store.dir.join("nested.md/inside.md").is_file());
    let index = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(index.contains("hand-written note"));
    assert!(index.contains("legacy-fact.md"));
}

#[test]
fn migration_preserves_partial_progress_when_later_directory_fails() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    write_fact(&store.global_dir, "global.md", LEGACY);
    write_fact(&store.dir, "project.md", LEGACY);
    fs::create_dir_all(store.dir.join(".migration-backup")).unwrap();
    fs::create_dir(backup(&store.dir, "project.md")).unwrap();

    let error = store.migrate_v2().unwrap_err();
    let (report, cause) = failure(error);

    assert_eq!(report.migrated, 1);
    assert_eq!(cause.code(), "memory.migration_backup");
    assert_eq!(
        fs::read(backup(&store.global_dir, "global.md")).unwrap(),
        LEGACY
    );
    assert_ne!(
        fs::read(store.global_dir.join("global.md")).unwrap(),
        LEGACY
    );
    assert_eq!(fs::read(store.dir.join("project.md")).unwrap(), LEGACY);
}

#[test]
fn migration_defaults_blank_version_and_leaves_migrated_fact_bytes_alone() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let current = Memory {
        id: "already-there".to_owned(),
        revision: 7,
        name: "Already There".to_owned(),
        scope: Some(FactScope::Global),
        body: "body".into(),
        ..Memory::default()
    };
    let bytes = render(&current, "Already There");
    write_fact(&store.global_dir, "already.md", &bytes);

    let report = store.migrate_v2_with_version(" \t\n").unwrap();

    assert_eq!(report.migrated, 0);
    assert_eq!(
        fs::read(store.global_dir.join("already.md")).unwrap(),
        bytes
    );
    assert!(!backup(&store.global_dir, "already.md").exists());
    let index = fs::read_to_string(store.global_dir.join("MEMORY.md")).unwrap();
    assert!(index.contains("already-there.md"));
}

#[test]
fn migration_manifest_uses_go_json_escaping() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    write_fact(&store.dir, "original-name.md", LEGACY);

    store.migrate_v2_with_version("  <dev&>  ").unwrap();

    let manifest = fs::read_to_string(backup(&store.dir, "manifest.json")).unwrap();
    assert!(manifest.contains("\\u003cdev\\u0026\\u003e"));
    let value: Value = serde_json::from_str(&manifest).unwrap();
    assert_eq!(value["app_version"], "<dev&>");
}

#[test]
fn migration_detects_prior_identity_from_raw_frontmatter() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let cases = [
        (
            "id-only.md",
            b"---\nname: ID Only\nid: explicit\n---\n\nbody\n".as_slice(),
        ),
        (
            "revision-only.md",
            b"---\nname: Revision Only\nrevision: 5\n---\n\nbody\n".as_slice(),
        ),
        (
            "zero-revision.md",
            b"---\nname: Zero Revision\nid: explicit\nrevision: 0\n---\n\nbody\n".as_slice(),
        ),
        (
            "blank-id.md",
            b"---\nname: Blank ID\nid: '   '\nrevision: 5\n---\n\nbody\n".as_slice(),
        ),
        (
            "migrated.md",
            b"---\nname: Migrated\nid: explicit\nrevision: 2\n---\n\nbody\n".as_slice(),
        ),
    ];
    for (name, bytes) in cases {
        write_fact(&store.dir, name, bytes);
    }

    let report = store.migrate_v2().unwrap();

    assert_eq!(report.migrated, 4);
    for (name, bytes) in &cases[..4] {
        assert_eq!(fs::read(backup(&store.dir, name)).unwrap(), *bytes);
        assert_ne!(fs::read(store.dir.join(name)).unwrap(), *bytes);
    }
    assert!(!backup(&store.dir, "migrated.md").exists());
    assert_eq!(fs::read(store.dir.join("migrated.md")).unwrap(), cases[4].1);
}

#[cfg(unix)]
#[test]
fn migration_backup_creates_private_root_and_files() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir();
    let store = store_at(tmp.path());
    write_fact(&store.dir, "original-name.md", LEGACY);

    store.migrate_v2().unwrap();

    let root_mode = fs::metadata(store.dir.join(".migration-backup"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(root_mode, 0o700);
    for name in ["manifest.json", "original-name.md"] {
        let mode = fs::metadata(backup(&store.dir, name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "{name}");
    }
}
