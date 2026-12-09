use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::fault::with_fault;
use super::{Error, FactScope, Memory, SaveOptions, Store, render};
use chrono::TimeZone;

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpmemoryrecovery")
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

fn artifact(dir: &Path, prefix: &str, memory: &Memory, stamp: i64) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("{prefix}-{}-{stamp}", memory.name));
    fs::write(&path, render(memory, &memory.name)).unwrap();
    path
}

fn save(store: &Store, memory: Memory) -> super::SaveResult {
    store.save(memory).unwrap()
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "injected recovery fault")
}

#[test]
fn archive_timestamp_round_trips_the_nineteen_byte_stamp() {
    let when = chrono::Utc
        .timestamp_opt(1_700_000_000, 123_000_000)
        .unwrap();
    let name = format!("{}-alpha.md", super::model::format_archive_time(when));
    assert_eq!(name, "20231114-221320.123-alpha.md");
    assert_eq!(super::read::archive_time_from_name(&name), Some(when));
    assert_eq!(
        super::read::archive_time_from_name("20231114-221320.12-alpha.md"),
        None
    );
    assert_eq!(
        super::read::archive_time_from_name("20231114-221320.1234-alpha.md"),
        None
    );
}

#[cfg(unix)]
#[test]
fn nofollow_read_rejects_a_symlink_without_reading_its_target() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir();
    let target = tmp.path().join("target.md");
    let link = tmp.path().join("linked.md");
    fs::write(&target, b"target bytes").unwrap();
    symlink(&target, &link).unwrap();

    assert!(super::root::read_nofollow(&link).is_err());
    assert_eq!(fs::read(target).unwrap(), b"target bytes");
}

#[test]
fn save_recovers_a_paired_rename_before_missing_id_refusal() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let old = fact("mem-recovery", 1, "alpha", "old bytes");
    artifact(&store.dir, ".retired", &old, 10);
    artifact(
        &store.dir,
        ".staged",
        &fact("mem-recovery", 2, "beta", "v2"),
        10,
    );

    let saved = store
        .save_with_options(
            fact("mem-recovery", 0, "beta", "v3"),
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .unwrap();

    assert_eq!(saved.memory.revision, 2);
    assert_eq!(saved.previous.unwrap().body, "old bytes");
    let active = store.read("mem-recovery").unwrap().unwrap();
    assert_eq!(active.name, "beta");
    assert_eq!(active.revision, 2);
    assert_eq!(active.body, "v3");
    assert!(fs::read_dir(&store.dir).unwrap().all(|entry| {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        !name.starts_with(".staged-") && !name.starts_with(".retired-")
    }));
}

#[test]
fn recovery_precedes_revision_cas_and_restores_the_old_revision() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let old = fact("mem-cas", 1, "alpha", "old bytes");
    artifact(&store.dir, ".retired", &old, 20);
    artifact(&store.dir, ".staged", &fact("mem-cas", 2, "beta", "v2"), 20);

    let error = store
        .save_with_options(
            fact("mem-cas", 0, "beta", "v3"),
            SaveOptions {
                expected_revision: 2,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.code(), "memory.revision_conflict");
    let active = store.read("mem-cas").unwrap().unwrap();
    assert_eq!(active.name, "alpha");
    assert_eq!(active.revision, 1);
    assert_eq!(active.body, "old bytes");
}

#[test]
fn recovery_chooses_the_greatest_paired_stamp() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    for (stamp, body) in [(30, "older"), (40, "newer")] {
        artifact(
            &store.dir,
            ".retired",
            &fact("mem-stamp", 1, "alpha", body),
            stamp,
        );
        artifact(
            &store.dir,
            ".staged",
            &fact("mem-stamp", 2, "beta", body),
            stamp,
        );
    }
    artifact(
        &store.dir,
        ".retired",
        &fact("mem-stamp", 1, "alpha", "unpaired"),
        50,
    );

    let error = store
        .save_with_options(
            fact("mem-stamp", 0, "beta", "update"),
            SaveOptions {
                expected_revision: 2,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.code(), "memory.revision_conflict");
    assert_eq!(store.read("mem-stamp").unwrap().unwrap().body, "newer");
    assert!(store.dir.join(".retired-alpha-50").exists());
}

#[test]
fn mismatched_and_unpaired_artifacts_are_left_untouched() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let retired = artifact(
        &store.dir,
        ".retired",
        &fact("mem-pair", 1, "alpha", "old"),
        60,
    );
    let staged = artifact(
        &store.dir,
        ".staged",
        &fact("mem-pair", 2, "beta", "new"),
        61,
    );

    let error = store
        .save(fact("mem-pair", 0, "beta", "update"))
        .unwrap_err();
    assert_eq!(error.code(), "memory.id_not_found");
    assert_eq!(
        fs::read(&retired).unwrap(),
        render(&fact("mem-pair", 1, "alpha", "old"), "alpha")
    );
    assert_eq!(
        fs::read(&staged).unwrap(),
        render(&fact("mem-pair", 2, "beta", "new"), "beta")
    );
}

#[test]
fn unreadable_retired_bytes_finish_the_rename_forward() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let old = fact("mem-forward", 1, "alpha", "old");
    let retired = artifact(&store.dir, ".retired", &old, 70);
    let staged = artifact(
        &store.dir,
        ".staged",
        &fact("mem-forward", 2, "beta", "new"),
        70,
    );
    let fault_path = retired.clone();
    let _fault = with_fault(Box::new(move |op, path| {
        (op == "read-fact" && path == fault_path).then(denied)
    }));

    let saved = store
        .save(fact("mem-forward", 0, "beta", "latest"))
        .unwrap();
    assert_eq!(saved.memory.revision, 3);
    assert_eq!(saved.previous.unwrap().body, "new");
    assert_eq!(store.read("mem-forward").unwrap().unwrap().body, "latest");
    assert!(!retired.exists());
    assert!(!staged.exists());
}

#[test]
fn forward_recovery_refuses_a_name_collision_and_preserves_artifacts() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let other = save(&store, fact("", 1, "beta", "other bytes")).memory;
    let retired = artifact(
        &store.dir,
        ".retired",
        &fact("mem-collision", 1, "alpha", "old"),
        80,
    );
    let staged = artifact(
        &store.dir,
        ".staged",
        &fact("mem-collision", 2, "beta", "new"),
        80,
    );
    let fault_path = retired.clone();
    let _fault = with_fault(Box::new(move |op, path| {
        (op == "read-fact" && path == fault_path).then(denied)
    }));

    let error = store
        .save(fact("mem-collision", 0, "beta", "update"))
        .unwrap_err();
    assert_eq!(error.code(), "memory.recovery_name_collision");
    assert_eq!(store.read(&other.id).unwrap().unwrap().body, "other bytes");
    assert!(retired.exists());
    assert!(staged.exists());
    assert_eq!(other.name, "beta");
}

#[test]
fn forward_recovery_refuses_a_slug_alias_collision_and_preserves_artifacts() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let other = save(&store, fact("", 1, "beta", "other bytes")).memory;
    fs::rename(store.dir.join("beta.md"), store.dir.join("gamma.md")).unwrap();
    let retired = artifact(
        &store.dir,
        ".retired",
        &fact("mem-alias", 1, "alpha", "old"),
        81,
    );
    let staged = artifact(
        &store.dir,
        ".staged",
        &fact("mem-alias", 2, "beta", "new"),
        81,
    );
    let fault_path = retired.clone();
    let _fault = with_fault(Box::new(move |op, path| {
        (op == "read-fact" && path == fault_path).then(denied)
    }));

    let error = store
        .save(fact("mem-alias", 0, "beta", "update"))
        .unwrap_err();

    assert_eq!(error.code(), "memory.recovery_name_collision");
    assert_eq!(
        error.to_string(),
        format!(
            "interrupted rename for memory id \"mem-alias\": name \"beta\" is now active as id {:?}",
            other.id
        )
    );
    assert!(matches!(
        &error,
        Error::RecoveryNameCollision { active_id: Some(active), .. } if active == &other.id
    ));
    assert_eq!(store.read(&other.id).unwrap().unwrap().body, "other bytes");
    assert!(!store.dir.join("beta.md").exists());
    assert!(retired.exists());
    assert!(staged.exists());
}

#[test]
fn recovery_pairs_stamps_across_project_and_global_directories() {
    let tmp = tempdir();
    let mut store = Store::new(tmp.path().join("project"));
    store.global_dir = tmp.path().join("global");
    artifact(
        &store.global_dir,
        ".retired",
        &fact("mem-cross", 1, "alpha", "global old"),
        90,
    );
    artifact(
        &store.dir,
        ".staged",
        &fact("mem-cross", 2, "beta", "project new"),
        90,
    );

    let saved = store
        .save_with_options(
            fact("mem-cross", 0, "alpha", "updated"),
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .unwrap();
    assert_eq!(
        saved.path,
        super::paths::absolute(&store.dir.join("alpha.md"))
    );
    assert_eq!(saved.memory.scope, Some(FactScope::Project));
    assert_eq!(saved.memory.revision, 2);
}

#[test]
fn name_only_save_does_not_trigger_id_recovery() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let retired = artifact(
        &store.dir,
        ".retired",
        &fact("mem-name", 1, "alpha", "old"),
        100,
    );
    let staged = artifact(
        &store.dir,
        ".staged",
        &fact("mem-name", 2, "beta", "new"),
        100,
    );

    let created = save(&store, fact("", 0, "beta", "unrelated")).memory;
    assert_ne!(created.id, "mem-name");
    assert!(retired.exists());
    assert!(staged.exists());
}

#[cfg(unix)]
#[test]
fn recovery_ignores_symlink_artifacts_without_touching_the_target() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory"));
    let target = tmp.path().join("outside.md");
    fs::write(
        &target,
        render(&fact("mem-link", 2, "beta", "linked"), "beta"),
    )
    .unwrap();
    artifact(
        &store.dir,
        ".retired",
        &fact("mem-link", 1, "alpha", "old"),
        110,
    );
    let staged = store.dir.join(".staged-beta-110");
    symlink(&target, &staged).unwrap();

    let error = store
        .save(fact("mem-link", 0, "beta", "update"))
        .unwrap_err();
    assert_eq!(error.code(), "memory.id_not_found");
    assert_eq!(
        fs::read(&target).unwrap(),
        render(&fact("mem-link", 2, "beta", "linked"), "beta")
    );
    assert!(
        fs::symlink_metadata(&staged)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}
