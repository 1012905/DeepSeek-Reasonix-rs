//! The remembered workspace list write half (SESS-085): locked updates, the
//! backup repair path, and the merge-once adoption of an older list.

use std::fs;
use std::path::{Path, PathBuf};

use reasonix_state::workspacelist::{self, DEFAULT_LOCK_WAIT, WorkspaceList};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp")
        .join("workspacelist");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpworkspacelist")
        .tempdir_in(&base)
        .unwrap()
}

fn list_path(dir: &Path) -> PathBuf {
    dir.join(workspacelist::FILE_NAME)
}

fn put(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
}

fn read_text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn read_keeps_windows_paths_intact_and_declares_its_constants() {
    let tmp = tempdir();
    let path = list_path(tmp.path());
    put(
        &path,
        r#"{"paths":["D:\\work\\app"," C:\\Users\\_\\x ",""],"launch":"C:\\Users\\_\\x"}"#,
    );
    let list = workspacelist::read(&path).unwrap();
    assert_eq!(list.paths, vec![r"D:\work\app", r"C:\Users\_\x"]);
    assert_eq!(list.launch, r"C:\Users\_\x");
    assert_eq!(workspacelist::FILE_NAME, "serve-workspaces.json");
    assert_eq!(workspacelist::ADOPTED_SUFFIX, ".adopted");
    assert_eq!(DEFAULT_LOCK_WAIT, std::time::Duration::from_secs(5));
}

#[test]
fn a_legacy_bare_array_reads_as_paths_and_launches_the_first() {
    let tmp = tempdir();
    let path = list_path(tmp.path());
    put(&path, r#"[" C:\\a ", "C:\\b"]"#);
    let list = workspacelist::read(&path).unwrap();
    assert_eq!(list.paths, vec![r"C:\a", r"C:\b"]);
    assert_eq!(list.launch, r"C:\a");
}

#[test]
fn missing_file_and_empty_path_are_empty_lists() {
    let tmp = tempdir();
    assert_eq!(
        workspacelist::read(&tmp.path().join("absent.json")).unwrap(),
        WorkspaceList::default()
    );
    assert_eq!(
        workspacelist::read(Path::new("")).unwrap(),
        WorkspaceList::default()
    );
}

#[test]
fn a_launch_outside_the_paths_falls_back_to_the_first_entry() {
    let tmp = tempdir();
    let path = list_path(tmp.path());
    put(&path, r#"{"paths":["C:\\a","C:\\b"], "launch":"C:\\gone"}"#);
    assert_eq!(workspacelist::read(&path).unwrap().launch, r"C:\a");
    put(&path, r#"{"paths":[], "launch":"C:\\gone"}"#);
    assert_eq!(workspacelist::read(&path).unwrap().launch, "");
}

#[test]
fn update_publishes_the_indented_object_shape_under_a_lock() {
    let tmp = tempdir();
    let path = list_path(tmp.path());
    workspacelist::update(&path, false, |list| {
        list.paths = vec!["C:\\a".to_owned(), "C:\\b".to_owned()];
        list.launch = "C:\\b".to_owned();
        Ok::<(), std::convert::Infallible>(())
    })
    .expect("update the created list");

    let text = read_text(&path);
    assert_eq!(
        text,
        "{\n  \"paths\": [\n    \"C:\\\\a\",\n    \"C:\\\\b\"\n  ],\n  \"launch\": \"C:\\\\b\"\n}"
    );
    assert_eq!(
        workspacelist::read(&path).unwrap(),
        WorkspaceList {
            paths: vec![r"C:\a".to_owned(), r"C:\b".to_owned()],
            launch: r"C:\b".to_owned(),
        }
    );
    // The lock file the writer held is a sibling, as in Go.
    assert!(path.with_file_name("serve-workspaces.json.lock").exists());
}

#[test]
fn an_empty_path_refuses_to_update() {
    let err = workspacelist::update(Path::new(""), false, |_| {
        Ok::<(), std::convert::Infallible>(())
    })
    .expect_err("no directory to write");
    assert_eq!(err.to_string(), "no workspace list directory");
}

#[test]
fn update_repairs_an_unparsable_list_by_setting_it_aside_as_a_backup() {
    let tmp = tempdir();
    let path = list_path(tmp.path());
    put(&path, "{broken");

    let err = workspacelist::update(&path, false, |list| {
        list.paths.push("C:\\a".to_owned());
        Ok::<(), std::convert::Infallible>(())
    })
    .expect_err("an unparsable list is an error without repair");
    assert!(matches!(
        err,
        workspacelist::UpdateError::Read(workspacelist::ReadError::Json(_))
    ));
    assert_eq!(read_text(&path), "{broken");

    workspacelist::update(&path, true, |list| {
        assert!(list.paths.is_empty(), "a repaired list restarts empty");
        list.paths.push("C:\\a".to_owned());
        Ok::<(), std::convert::Infallible>(())
    })
    .expect("repair proceeds");

    let backups: Vec<String> = fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("serve-workspaces.json.bak-"))
        .collect();
    assert_eq!(backups.len(), 1, "backups: {backups:?}");
    assert_eq!(
        read_text(&tmp.path().join(&backups[0])),
        "{broken",
        "the backup keeps the raw bytes"
    );
    assert_eq!(workspacelist::read(&path).unwrap().paths, vec![r"C:\a"]);
}

#[test]
fn a_mutation_error_leaves_the_file_untouched() {
    #[derive(Debug, thiserror::Error)]
    #[error("refused by the surface")]
    struct Refused;

    let tmp = tempdir();
    let path = list_path(tmp.path());
    put(&path, r#"{"paths":["C:\\a"]}"#);
    let err = workspacelist::update(&path, false, |_| Err(Refused)).expect_err("mutation refused");
    assert!(matches!(err, workspacelist::UpdateError::Mutation(Refused)));
    assert_eq!(read_text(&path), r#"{"paths":["C:\\a"]}"#);
}

#[test]
fn merge_once_appends_missing_paths_keeps_order_and_fills_launch() {
    let tmp = tempdir();
    let current = tmp.path().join("cur.json");
    let old = tmp.path().join("old.json");
    put(&current, r#"{"paths":["a","b"],"launch":"b"}"#);
    put(&old, r#"["b","c"]"#);

    assert_eq!(workspacelist::merge_once(&current, &old).expect("merge"), 1);
    let merged = workspacelist::read(&current).unwrap();
    assert_eq!(merged.paths, vec!["a", "b", "c"]);
    assert_eq!(merged.launch, "b", "the current launch project stays");
    assert!(!old.exists(), "the old list is set aside");
    assert!(tmp.path().join("old.json.adopted").exists());

    assert_eq!(
        workspacelist::merge_once(&current, &old).expect("second merge"),
        0
    );
    assert_eq!(
        workspacelist::read(&current).unwrap().paths,
        vec!["a", "b", "c"]
    );
}

#[test]
fn merge_once_into_a_missing_list_creates_it_with_the_old_launch() {
    let tmp = tempdir();
    let current = tmp.path().join("cur.json");
    let old = tmp.path().join("old.json");
    put(&old, r#"{"paths":["x"],"launch":"x"}"#);

    assert_eq!(workspacelist::merge_once(&current, &old).expect("merge"), 1);
    let merged = workspacelist::read(&current).unwrap();
    assert_eq!(merged.paths, vec!["x"]);
    assert_eq!(merged.launch, "x");
}

#[test]
fn merge_once_refuses_an_unreadable_old_list_and_keeps_it() {
    let tmp = tempdir();
    let current = tmp.path().join("cur.json");
    let old = tmp.path().join("old.json");
    put(&current, r#"{"paths":["a"]}"#);
    put(&old, "{broken");

    let err = workspacelist::merge_once(&current, &old).expect_err("corrupt old list");
    assert!(
        err.to_string().starts_with("workspace list "),
        "error names the list: {err}"
    );
    assert!(
        old.exists(),
        "a list that could not be read stays where it is"
    );
}

#[test]
fn update_without_a_longer_bound_gives_up_while_the_lock_is_held() {
    let tmp = tempdir();
    let path = list_path(tmp.path());
    let holder_path = path.clone();
    // The holder announces itself from inside the lock holder, so the contended
    // attempt below starts after the lock is provably held. Sleeping for a fixed
    // span instead let thread-start latency decide the outcome on slower runners.
    let (announce, held) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        workspacelist::update_with_wait(
            &holder_path,
            std::time::Duration::from_secs(5),
            false,
            |list| {
                list.paths.push("held".to_owned());
                announce.send(()).expect("announce the held lock");
                std::thread::sleep(std::time::Duration::from_millis(250));
                Ok::<(), std::convert::Infallible>(())
            },
        )
    });
    held.recv_timeout(std::time::Duration::from_secs(5))
        .expect("the holder reaches its body");
    let err =
        workspacelist::update_with_wait(&path, std::time::Duration::from_millis(50), false, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .expect_err("contended update inside its bound gives up");
    assert!(
        matches!(err, workspacelist::UpdateError::Lock(_)),
        "error carries the lock identity: {err}"
    );
    holder.join().unwrap().expect("holder writes");
    assert_eq!(workspacelist::read(&path).unwrap().paths, vec!["held"]);
}

#[test]
fn a_bounded_wait_lets_queued_writers_finish() {
    let tmp = tempdir();
    let path = list_path(tmp.path());
    let mut handles = Vec::new();
    for i in 0..4 {
        let writer = path.clone();
        handles.push(std::thread::spawn(move || {
            workspacelist::update_with_wait(
                &writer,
                std::time::Duration::from_secs(4),
                true,
                |list| {
                    std::thread::sleep(std::time::Duration::from_millis(30));
                    list.paths.push(format!("p{i}"));
                    Ok::<(), std::convert::Infallible>(())
                },
            )
        }));
    }
    for handle in handles {
        handle
            .join()
            .unwrap()
            .expect("queued writer inside its bound");
    }
    assert_eq!(workspacelist::read(&path).unwrap().paths.len(), 4);
}
