//! The repair derived-state reset (SESS-090, docs/contracts/session-format.md
//! §19.6): tabs/projects/window/zoom, quarantine naming and the undo journal.

use std::fs;
use std::path::{Path, PathBuf};

use reasonix_platform::repair::derived::{
    DerivedTarget, RebuildError, RebuildHooks, derived_state_paths, rebuild_derived_state,
    rebuild_derived_state_with, target_paths,
};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp")
        .join("repair-derived");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmprepair")
        .tempdir_in(&base)
        .unwrap()
}

struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: PathBuf,
    locks: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let state = tmp.path().join("state");
    let locks = tmp.path().join("locks");
    for dir in [&home, &state, &locks] {
        fs::create_dir_all(dir).unwrap();
    }
    Fixture {
        _tmp: tmp,
        home,
        state,
        locks,
    }
}

fn put(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
}

fn quarantines(dir: &Path, name: &str) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|base| base.to_string_lossy().starts_with(name))
                .unwrap_or(false)
        })
        .collect()
}

#[test]
fn derived_paths_map_the_two_roots() {
    let fix = fixture();
    let paths = derived_state_paths(&fix.home, &fix.state);
    assert_eq!(
        paths[&DerivedTarget::Tabs],
        fix.home.join("desktop-tabs.json")
    );
    assert_eq!(
        paths[&DerivedTarget::Projects],
        fix.home.join("desktop-projects.json")
    );
    assert_eq!(
        paths[&DerivedTarget::Window],
        fix.state.join("desktop-window.json")
    );
    assert_eq!(
        paths[&DerivedTarget::Zoom],
        fix.state.join("desktop-zoom.json")
    );
    assert_eq!(DerivedTarget::Tabs.as_str(), "tabs");
    assert_eq!(DerivedTarget::Projects.as_str(), "projects");
    assert_eq!(DerivedTarget::Window.as_str(), "window");
    assert_eq!(DerivedTarget::Zoom.as_str(), "zoom");
}

#[test]
fn an_unknown_target_keeps_the_go_sentence() {
    let fix = fixture();
    let err = target_paths(&fix.home, &fix.state, "bogus").expect_err("unknown target");
    assert_eq!(
        err,
        RebuildError::UnknownTarget {
            target: "bogus".to_owned()
        }
    );
    assert_eq!(
        err.to_string(),
        "unknown derived-state target \"bogus\" (want tabs|projects|window|zoom|all)"
    );

    let all: Vec<DerivedTarget> = target_paths(&fix.home, &fix.state, "all")
        .unwrap()
        .into_iter()
        .map(|(target, _)| target)
        .collect();
    assert_eq!(
        all,
        vec![
            DerivedTarget::Projects,
            DerivedTarget::Tabs,
            DerivedTarget::Window,
            DerivedTarget::Zoom
        ],
        "all is sorted by name, as Go ranges the sorted map"
    );
    let one = target_paths(&fix.home, &fix.state, "  TABS ").unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].0, DerivedTarget::Tabs);
}

#[test]
fn resets_one_target_and_quarantines_it_with_the_utc_stamp() {
    let fix = fixture();
    let tabs = fix.home.join("desktop-tabs.json");
    put(&tabs, "{\"tabs\":[1]}");

    let applied = rebuild_derived_state(&fix.home, &fix.state, &fix.locks, "tabs").expect("reset");
    assert_eq!(applied.len(), 1);
    assert!(!tabs.exists());
    let name = applied[0]
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let stamp = applied[0]
        .file_name()
        .unwrap()
        .to_string_lossy()
        .trim_start_matches("desktop-tabs.json.reasonix-rebuild-")
        .to_owned();
    assert!(
        name.starts_with("desktop-tabs.json.reasonix-rebuild-"),
        "{name}"
    );
    assert_eq!(stamp.len(), 16, "20060102T150405Z: {stamp}");
    assert!(stamp.ends_with('Z'), "{stamp}");
    assert_eq!(fs::read_to_string(&applied[0]).unwrap(), "{\"tabs\":[1]}");
    assert!(
        !fix.locks
            .join("repair-mutation-locks")
            .read_dir()
            .unwrap()
            .next()
            .is_none(),
        "the mutation locks were taken under the locks root"
    );
}

#[test]
fn all_resets_every_present_target_and_skips_missing_ones() {
    let fix = fixture();
    let tabs = fix.home.join("desktop-tabs.json");
    let window = fix.state.join("desktop-window.json");
    put(&tabs, "tabs");
    put(&window, "window");

    let applied =
        rebuild_derived_state(&fix.home, &fix.state, &fix.locks, "all").expect("reset all");
    assert_eq!(applied.len(), 2);
    assert!(!tabs.exists());
    assert!(!window.exists());

    let again = rebuild_derived_state(&fix.home, &fix.state, &fix.locks, "all").expect("second");
    assert!(again.is_empty(), "nothing left to reset: {again:?}");
}

#[test]
fn a_missing_target_resets_nothing_and_writes_no_journal() {
    let fix = fixture();
    let applied = rebuild_derived_state(&fix.home, &fix.state, &fix.locks, "zoom").expect("no-op");
    assert!(applied.is_empty());
    assert!(!fix.state.join("repair").join("last-repair.json").exists());
    assert!(
        !fix.state
            .join("repair")
            .join("pending-repair.json")
            .exists()
    );
}

#[test]
fn a_target_changed_before_the_rename_is_refused_and_left_in_place() {
    let fix = fixture();
    let projects = fix.home.join("desktop-projects.json");
    put(&projects, "confirmed");
    let changed = projects.clone();
    let hooks = RebuildHooks {
        before_rename: Some(&move |path: &Path| {
            if path == changed {
                fs::write(path, "changed after the preview").unwrap();
            }
        }),
        after_prepare: None,
        after_rename: None,
    };
    let err = rebuild_derived_state_with(&fix.home, &fix.state, &fix.locks, "projects", &hooks)
        .expect_err("a changed target is refused");
    assert!(
        err.to_string().starts_with(
            "repair plan preview changed since confirmation; re-preview and re-confirm (expected "
        ),
        "{err}"
    );
    assert_eq!(
        fs::read_to_string(&projects).unwrap(),
        "changed after the preview"
    );
    assert!(quarantines(&fix.home, "desktop-projects.json.reasonix-rebuild-").is_empty());
}

#[test]
fn a_recreated_target_keeps_the_confirmed_state_in_quarantine() {
    let fix = fixture();
    let tabs = fix.home.join("desktop-tabs.json");
    put(&tabs, "confirmed");
    let recreated = tabs.clone();
    let hooks = RebuildHooks {
        before_rename: None,
        after_prepare: None,
        after_rename: Some(&move |path: &Path| {
            if path == recreated {
                fs::write(path, "written during the quarantine").unwrap();
            }
        }),
    };
    let err = rebuild_derived_state_with(&fix.home, &fix.state, &fix.locks, "tabs", &hooks)
        .expect_err("a recreated target is refused");
    let RebuildError::RecreatedDuringQuarantine { quarantine } = &err else {
        panic!("wrong error: {err:?}");
    };
    assert!(Path::new(quarantine).exists());
    assert_eq!(
        fs::read_to_string(Path::new(quarantine)).unwrap(),
        "confirmed"
    );
    assert_eq!(
        fs::read_to_string(&tabs).unwrap(),
        "written during the quarantine"
    );
    assert_eq!(
        err.to_string(),
        format!(
            "repair plan preview changed since confirmation; target was recreated during quarantine; confirmed state remains at {quarantine}"
        )
    );
}

#[test]
fn a_quarantined_node_that_changed_is_refused_and_put_back() {
    let fix = fixture();
    let zoom = fix.state.join("desktop-zoom.json");
    put(&zoom, "confirmed");
    let target = zoom.clone();
    let corrupt = move |path: &Path| {
        let stem = format!(
            "{}{}",
            path.file_name().unwrap().to_string_lossy(),
            ".reasonix-rebuild-"
        );
        for entry in fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
        {
            if entry.file_name().to_string_lossy().starts_with(&stem) {
                fs::write(entry.path(), "changed during the quarantine").unwrap();
            }
        }
    };
    let hooks = RebuildHooks {
        before_rename: None,
        after_prepare: None,
        after_rename: Some(&corrupt),
    };
    let err = rebuild_derived_state_with(&fix.home, &fix.state, &fix.locks, "zoom", &hooks)
        .expect_err("a changed quarantine is refused");
    assert!(
        err.to_string().starts_with(
            "repair plan preview changed since confirmation; re-preview and re-confirm (expected "
        ),
        "{err}"
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "changed during the quarantine",
        "the node goes back where it was found, even changed"
    );
    assert!(quarantines(&fix.state, "desktop-zoom.json.reasonix-rebuild-").is_empty());
}

#[test]
fn a_commit_that_cannot_be_written_puts_the_target_back() {
    let fix = fixture();
    let tabs = fix.home.join("desktop-tabs.json");
    put(&tabs, "confirmed");
    fs::create_dir_all(fix.state.join("repair").join("last-repair.json")).unwrap();

    let err = rebuild_derived_state(&fix.home, &fix.state, &fix.locks, "tabs")
        .expect_err("a journal that cannot be written is refused");
    assert!(
        err.to_string()
            .starts_with("commit derived-state undo state: "),
        "{err}"
    );
    assert_eq!(fs::read_to_string(&tabs).unwrap(), "confirmed");
    assert!(quarantines(&fix.home, "desktop-tabs.json.reasonix-rebuild-").is_empty());
}

#[test]
fn the_journal_records_the_prepared_change_before_the_rename_and_commits_after() {
    let fix = fixture();
    let zoom = fix.state.join("desktop-zoom.json");
    put(&zoom, "{\"zoom\":1}");

    let applied = rebuild_derived_state(&fix.home, &fix.state, &fix.locks, "zoom").expect("reset");
    let journal = fix.state.join("repair").join("last-repair.json");
    let raw = fs::read_to_string(&journal).unwrap();
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["schemaVersion"], 1);
    assert!(value["id"].as_str().unwrap().starts_with("repair-"));
    let change = &value["changes"][0];
    assert_eq!(change["scope"], "derived:zoom");
    assert_eq!(
        change["targetPath"].as_str().unwrap(),
        zoom.to_string_lossy()
    );
    assert_eq!(
        change["previousPath"].as_str().unwrap(),
        applied[0].to_string_lossy()
    );
    let state_id = change["previousStateId"].as_str().unwrap();
    assert_eq!(state_id.len(), 64, "sha256 hex: {state_id}");
    assert!(
        !fix.state
            .join("repair")
            .join("pending-repair.json")
            .exists()
    );

    let log = fs::read_to_string(fix.state.join("repair").join("repair-log.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 1);
    let logged: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(logged["changes"][0]["scope"], "derived:zoom");
}

#[test]
fn the_pending_journal_holds_the_prepared_change_while_the_rename_runs() {
    let fix = fixture();
    let window = fix.state.join("desktop-window.json");
    put(&window, "window");
    let pending_seen = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let seen = std::rc::Rc::clone(&pending_seen);
    let pending_path = fix.state.join("repair").join("pending-repair.json");
    let pending_clone = pending_path.clone();
    let hook = move |_: &Path| {
        *seen.borrow_mut() = fs::read_to_string(&pending_clone).unwrap_or_default();
    };
    let hooks = RebuildHooks {
        before_rename: None,
        after_prepare: Some(&hook),
        after_rename: None,
    };
    rebuild_derived_state_with(&fix.home, &fix.state, &fix.locks, "window", &hooks).expect("reset");
    let pending = pending_seen.borrow().clone();
    let value: serde_json::Value = serde_json::from_str(&pending).unwrap();
    let change = &value["changes"][0];
    assert_eq!(change["prepared"], true);
    assert_eq!(change["scope"], "derived:window");
    assert!(
        change["previousPath"]
            .as_str()
            .unwrap()
            .contains(".reasonix-rebuild-")
    );
    assert!(
        !pending_path.exists(),
        "the commit consumes the pending file"
    );
}
