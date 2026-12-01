//! Adoption of what an earlier storage relocation left in the home root
//! (SESS-089, docs/contracts/session-format.md §19.5).

use std::fs;
use std::path::{Path, PathBuf};

use reasonix_state::relocation::{AdoptionNotice, adopt_relocated_state_entries};
use reasonix_state::workspacelist;

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-tmp")
        .join("relocation");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmprelocation")
        .tempdir_in(&base)
        .unwrap()
}

fn seed(dir: &Path, name: &str, file: &str) {
    fs::create_dir_all(dir.join(name)).unwrap();
    fs::write(dir.join(name).join(file), "x").unwrap();
}

fn put(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

/// A default install whose state root was moved by configuration: the
/// previous root and the new one.
fn relocated() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let state = tmp.path().join("moved-state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();
    (tmp, home, state)
}

const EARLY_MOVES_LEFT: &[&str] = &[
    "appearance",
    "themes",
    "repair",
    "serve-workspaces.json",
    "memory",
    "schedules",
    "peers",
    "trusted",
    "machine-id.key",
    "mcp-global-migration-v1",
    "commands",
    "rules",
    "agent-presets",
    "sandbox",
    "workspaces",
    "REASONIX.md",
    "AGENTS.md",
    "CLAUDE.md",
    "REASONIX.local.md",
    "AGENTS.local.md",
    "CLAUDE.local.md",
];

fn adopt(home: &Path, state: &Path) -> (Vec<String>, Vec<AdoptionNotice>) {
    let mut notices = Vec::new();
    let adopted =
        adopt_relocated_state_entries(home, state, EARLY_MOVES_LEFT, false, &mut |notice| {
            notices.push(notice)
        });
    (adopted, notices)
}

#[test]
fn a_redirected_run_adopts_nothing() {
    let (_tmp, home, state) = relocated();
    seed(&home, "appearance", "wp.png");
    let mut notices = Vec::new();
    let adopted =
        adopt_relocated_state_entries(&home, &state, EARLY_MOVES_LEFT, true, &mut |notice| {
            notices.push(notice)
        });
    assert!(adopted.is_empty());
    assert!(notices.is_empty());
    assert!(home.join("appearance").exists());
}

#[test]
fn adoption_brings_across_what_the_first_move_left() {
    let (_tmp, home, state) = relocated();
    seed(&home, "appearance", "wp.png");
    seed(&home, "themes", "pack.json");
    seed(&home, "repair", "backup.toml");
    seed(&home, "sessions", "old.jsonl");
    put(&home.join(workspacelist::FILE_NAME), r#"{"paths":["/w"]}"#);

    let (adopted, notices) = adopt(&home, &state);
    assert_eq!(
        adopted,
        vec![
            "appearance".to_owned(),
            "themes".to_owned(),
            "repair".to_owned(),
            workspacelist::FILE_NAME.to_owned()
        ]
    );
    assert!(state.join("serve-workspaces.json").exists());
    for name in ["appearance", "themes", "repair"] {
        assert!(state.join(name).is_dir(), "{name} was left behind");
    }
    // sessions was always owned, so the move already took it; bringing it
    // across would resurrect history the user has deleted since.
    assert!(!state.join("sessions").exists());
    assert_eq!(notices.len(), 1);
    assert!(matches!(&notices[0], AdoptionNotice::Brought(_)));
}

#[test]
fn an_adopted_directory_merges_missing_files_and_keeps_the_new_roots_own() {
    let (_tmp, home, state) = relocated();
    put(&home.join("memory/global/old.md"), "old");
    put(&home.join("memory/global/shared.md"), "from old");
    put(&state.join("memory/global/shared.md"), "from new");

    let (adopted, _) = adopt(&home, &state);
    assert_eq!(adopted, vec!["memory".to_owned()]);
    assert_eq!(text(&state.join("memory/global/old.md")), "old");
    assert_eq!(
        text(&state.join("memory/global/shared.md")),
        "from new",
        "the new root's file was overwritten"
    );
    assert!(!home.join("memory").exists());
    assert!(home.join("memory.adopted").exists());

    let (again, _) = adopt(&home, &state);
    assert!(again.is_empty(), "a second run adopted {again:?}");
}

#[test]
fn loose_files_move_without_overwriting_and_a_lost_file_is_not_renamed_away() {
    let (_tmp, home, state) = relocated();
    put(&home.join("AGENTS.md"), "standing rules");
    put(&home.join("REASONIX.md"), "old reasonix");
    put(&state.join("REASONIX.md"), "new reasonix");
    put(&home.join("machine-id.key"), "key");
    put(&home.join("schedules/a.json"), "{}");
    put(&state.join("schedules/b.json"), "{}");

    let (adopted, _) = adopt(&home, &state);
    assert_eq!(
        adopted,
        vec![
            "schedules".to_owned(),
            "machine-id.key".to_owned(),
            "AGENTS.md".to_owned()
        ]
    );
    assert_eq!(text(&state.join("AGENTS.md")), "standing rules");
    assert_eq!(text(&state.join("REASONIX.md")), "new reasonix");
    assert!(
        home.join("REASONIX.md").exists(),
        "the old file was renamed away"
    );
    assert!(state.join("machine-id.key").exists());
    assert!(state.join("schedules/a.json").exists());
    assert!(state.join("schedules/b.json").exists());
}

#[test]
fn the_project_list_merges_once_and_a_forgotten_project_does_not_return() {
    let (_tmp, home, state) = relocated();
    let old_list = home.join(workspacelist::FILE_NAME);
    let new_list = state.join(workspacelist::FILE_NAME);
    put(
        &old_list,
        r#"{"paths":["D:\\work\\app","D:\\work\\lib"],"launch":"D:\\work\\app"}"#,
    );
    put(
        &new_list,
        r#"{"paths":["D:\\work\\new","D:\\work\\lib"],"launch":"D:\\work\\new"}"#,
    );

    let (adopted, _) = adopt(&home, &state);
    assert_eq!(adopted, vec![workspacelist::FILE_NAME.to_owned()]);
    let merged = workspacelist::read(&new_list).unwrap();
    assert_eq!(
        merged.paths,
        vec![r"D:\work\new", r"D:\work\lib", r"D:\work\app"]
    );
    assert_eq!(merged.launch, r"D:\work\new");
    assert!(!old_list.exists());
    assert!(home.join("serve-workspaces.json.adopted").exists());

    put(&new_list, r#"{"paths":["D:\\work\\new"]}"#);
    let (again, _) = adopt(&home, &state);
    assert!(again.is_empty());
    assert_eq!(workspacelist::read(&new_list).unwrap().paths.len(), 1);
}

#[test]
fn an_unmoved_install_is_left_alone() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    put(&home.join("AGENTS.md"), "rules");
    put(&home.join("memory/global/m.md"), "m");
    put(&home.join(workspacelist::FILE_NAME), r#"{"paths":["/w"]}"#);

    let (adopted, notices) = adopt(&home, &home);
    assert!(adopted.is_empty());
    assert!(notices.is_empty());
    for name in ["AGENTS.md", "memory", workspacelist::FILE_NAME] {
        assert!(home.join(name).exists(), "{name} was set aside");
    }
}

#[cfg(unix)]
#[test]
fn a_linked_entry_points_at_data_this_run_does_not_own() {
    let (tmp, home, state) = relocated();
    let target = tmp.path().join("dotfiles-memory");
    put(&target.join("global/m.md"), "m");
    std::os::unix::fs::symlink(&target, home.join("memory")).unwrap();

    let (adopted, _) = adopt(&home, &state);
    assert!(adopted.is_empty(), "adopted {adopted:?}");
    assert!(home.join("memory").exists(), "the link was renamed away");
    assert!(!home.join("memory.adopted").exists());
    assert!(!state.join("memory").exists());
    assert_eq!(text(&target.join("global/m.md")), "m");
}

#[cfg(unix)]
#[test]
fn an_entry_that_is_neither_a_file_nor_a_directory_is_left_alone() {
    // A bound socket is the irregular entry Go's Lstat mode check refuses: it
    // is not data this run owns, and renaming it away would disable a service.
    // It is created under a short root because `bind` refuses a path longer
    // than SUN_LEN, which the workspace temp root exceeds on a CI runner.
    let base =
        std::path::PathBuf::from("/tmp").join(format!("reasonix-adopt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let home = base.join("home");
    let state = base.join("moved-state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();
    seed(&home, "appearance", "wp.png");
    put(&state.join("appearance"), "destination side of the move");
    let socket = home.join("sk");
    std::os::unix::net::UnixListener::bind(&socket).expect("bind test socket");

    let mut notices = Vec::new();
    let adopted =
        adopt_relocated_state_entries(&home, &state, &["appearance", "sk"], false, &mut |notice| {
            notices.push(notice)
        });
    assert_eq!(adopted, vec!["appearance".to_owned()]);
    assert!(socket.exists(), "the socket was renamed away");
    assert!(!home.join("sk.adopted").exists());
    assert!(!state.join("sk").exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn a_per_entry_failure_is_reported_and_the_rest_proceed() {
    let (_tmp, home, state) = relocated();
    seed(&home, "appearance", "wp.png");
    seed(&home, "themes", "pack.json");
    put(
        &state.join("appearance"),
        "a file where the source is a directory",
    );

    let (adopted, notices) = adopt(&home, &state);
    assert_eq!(adopted, vec!["themes".to_owned()]);
    assert!(
        notices.iter().any(
            |notice| matches!(notice, AdoptionNotice::Failed { name, .. } if name == "appearance")
        ),
        "notices: {notices:?}"
    );
    assert!(state.join("themes").is_dir());
    assert!(home.join("appearance").exists(), "the failed entry stays");
}

#[test]
fn notices_carry_the_go_event_texts() {
    let brought = AdoptionNotice::Brought(vec!["appearance".to_owned(), "themes".to_owned()]);
    assert_eq!(
        brought.text(),
        "brought [appearance themes] across from the previous storage location"
    );
    let failed = AdoptionNotice::Failed {
        name: "appearance".to_owned(),
        error: "denied".to_owned(),
    };
    assert_eq!(
        failed.text(),
        "could not bring appearance across from the previous storage location: denied"
    );
}
