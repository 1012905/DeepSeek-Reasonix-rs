use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use super::{Memory, Store};

const CHILD_ENV: &str = "REASONIX_MEMORY_LOCK_TEST_CHILD";
const READY_ENV: &str = "REASONIX_MEMORY_LOCK_TEST_READY";
const RELEASE_ENV: &str = "REASONIX_MEMORY_LOCK_TEST_RELEASE";
const LOCK_ENV: &str = "REASONIX_MEMORY_LOCK_TEST_PATH";
const ISOLATED_ENV: &str = "REASONIX_MEMORY_LOCK_TEST_ISOLATED";

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpmemorylock")
        .tempdir_in(base)
        .unwrap()
}

fn fact(name: &str) -> Memory {
    Memory {
        name: name.to_owned(),
        description: format!("description for {name}"),
        body: "body".into(),
        ..Memory::default()
    }
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        assert!(Instant::now() < deadline, "timed out waiting for {path:?}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn child_process_holds_one_lock_until_released() {
    let Some(path) = std::env::var_os(LOCK_ENV) else {
        return;
    };
    let ready = PathBuf::from(std::env::var_os(READY_ENV).unwrap());
    let release = PathBuf::from(std::env::var_os(RELEASE_ENV).unwrap());
    let guard = reasonix_core::filelock::acquire(Path::new(&path), Duration::from_secs(5)).unwrap();
    fs::write(ready, b"ready").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !release.exists() {
        assert!(Instant::now() < deadline, "child lock was not released");
        thread::sleep(Duration::from_millis(10));
    }
    drop(guard);
}

#[test]
fn mutation_keys_are_canonical_sorted_and_deduplicated() {
    let tmp = tempdir();
    let project = tmp.path().join("project");
    let global = tmp.path().join("global");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&global).unwrap();
    let mut store = Store::new(project.join("nested/.."));
    store.global_dir = global.clone();

    let keys = super::lock::mutation_lock_keys(&store);

    assert_eq!(keys.len(), 2);
    assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(keys.iter().all(|key| !key.contains("nested/..")));
    assert_eq!(keys, super::lock::mutation_lock_keys(&store));
}

#[test]
fn mutation_creates_persistent_sha256_named_lock_files() {
    let tmp = tempdir();
    let root = tmp.path().join("locks");
    let store = Store::new(tmp.path().join("memory")).with_lock_dir(&root);
    let key = super::lock::mutation_lock_keys(&store)[0].clone();
    let expected = super::lock::memory_lock_path(&root, &key);

    let guard = store.lock_mutations().unwrap();
    assert!(expected.is_file());
    assert_eq!(expected.file_name().unwrap().to_string_lossy().len(), 69);
    drop(guard);
    assert!(expected.is_file());
}

#[test]
fn a_peer_process_excludes_save_and_the_lock_survives_release() {
    let tmp = tempdir();
    let root = tmp.path().join("locks");
    let store = Store::new(tmp.path().join("memory")).with_lock_dir(&root);
    let key = super::lock::mutation_lock_keys(&store)[0].clone();
    let lock = super::lock::memory_lock_path(&root, &key);
    fs::create_dir_all(&root).unwrap();
    let ready = tmp.path().join("ready");
    let release = tmp.path().join("release");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("memory::lock_tests::child_process_holds_one_lock_until_released")
        .env(CHILD_ENV, "1")
        .env(READY_ENV, &ready)
        .env(RELEASE_ENV, &release)
        .env(LOCK_ENV, &lock)
        .spawn()
        .unwrap();
    wait_for(&ready);

    let error = store.save(fact("alpha")).unwrap_err();
    assert!(matches!(error, super::Error::StoreLocked { .. }));
    assert!(!store.dir.join("alpha.md").exists());
    fs::write(release, b"release").unwrap();
    assert!(child.wait().unwrap().success());
    assert!(lock.is_file());
    store.save(fact("alpha")).unwrap();
}

#[test]
fn partial_acquisition_releases_earlier_locks() {
    let tmp = tempdir();
    let root = tmp.path().join("locks");
    let mut store = Store::new(tmp.path().join("project")).with_lock_dir(&root);
    store.global_dir = tmp.path().join("global");
    let keys = super::lock::mutation_lock_keys(&store);
    let first = super::lock::memory_lock_path(&root, &keys[0]);
    let second = super::lock::memory_lock_path(&root, &keys[1]);
    fs::create_dir_all(&root).unwrap();
    let held = reasonix_core::filelock::acquire(&second, Duration::from_secs(5)).unwrap();

    let error = store.lock_mutations().err().unwrap();
    assert!(matches!(error, super::Error::StoreLocked { .. }));
    drop(held);
    assert!(reasonix_core::filelock::try_acquire(&first).is_ok());
}

#[test]
fn one_deadline_bounds_all_directory_lock_waits() {
    if std::env::var_os(ISOLATED_ENV).is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("memory::lock_tests::one_deadline_bounds_all_directory_lock_waits")
            .env(ISOLATED_ENV, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let tmp = tempdir();
    let root = tmp.path().join("locks");
    let mut store = Store::new(tmp.path().join("project")).with_lock_dir(&root);
    store.global_dir = tmp.path().join("global");
    let keys = super::lock::mutation_lock_keys(&store);
    let first = super::lock::memory_lock_path(&root, &keys[0]);
    let second = super::lock::memory_lock_path(&root, &keys[1]);
    fs::create_dir_all(&root).unwrap();
    let held_second = reasonix_core::filelock::acquire(&second, Duration::from_secs(5)).unwrap();
    let ready = tmp.path().join("ready");
    let first_thread = {
        let first = first.clone();
        let ready = ready.clone();
        thread::spawn(move || {
            let guard = reasonix_core::filelock::acquire(&first, Duration::from_secs(5)).unwrap();
            fs::write(ready, b"ready").unwrap();
            thread::sleep(Duration::from_secs(1));
            drop(guard);
        })
    };
    wait_for(&ready);

    let started = Instant::now();
    let error = store.lock_mutations().err().unwrap();
    let elapsed = started.elapsed();
    assert!(matches!(error, super::Error::StoreLocked { .. }));
    assert!(elapsed < Duration::from_millis(2800), "elapsed {elapsed:?}");
    first_thread.join().unwrap();
    drop(held_second);
}

#[test]
fn empty_lock_root_is_a_typed_mutation_refusal() {
    let tmp = tempdir();
    let store = Store::new(tmp.path().join("memory")).with_lock_dir("");
    let error = store.save(fact("alpha")).unwrap_err();
    assert_eq!(error.code(), "memory.store_lock_unavailable");
    assert!(!store.dir.join("alpha.md").exists());
}

#[cfg(unix)]
#[test]
fn lock_root_and_files_use_private_modes() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir();
    let root = tmp.path().join("locks");
    let store = Store::new(tmp.path().join("memory")).with_lock_dir(&root);
    let guard = store.lock_mutations().unwrap();
    assert_eq!(
        fs::metadata(&root).unwrap().permissions().mode() & 0o777,
        0o700
    );
    for entry in fs::read_dir(&root).unwrap() {
        let path = entry.unwrap().path();
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    drop(guard);
}
