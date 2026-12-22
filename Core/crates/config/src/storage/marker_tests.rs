//! The root marker (Go `marker.go`, whose cases sit in `adopt_test.go`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::paths::DirEnv;
use crate::roots::{RootEnv, RootId};

use super::marker::{
    MARKER_NAME, foreign_entries, holds_root, read_marker, record_relocated_roots, write_marker,
};

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|name| (*name).to_owned()).collect()
}

/// Writes a claim the way the reference does, and reads it back.
fn mark(dir: &Path, root: RootId, from: &str) {
    write_marker(dir, root, from).expect("write the marker");
}

/// Binds the roots under `base` with nothing pinned, so a run reaches the branch
/// that is allowed to write into a configured location.
fn unpinned(base: &Path, configured: Vec<(RootId, PathBuf)>) -> RootEnv {
    let lossy = base.to_string_lossy().into_owned();
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    for name in ["HOME", "USERPROFILE", "XDG_CACHE_HOME", "LOCALAPPDATA"] {
        vars.insert((*name).to_owned(), lossy.clone());
    }
    RootEnv {
        env: DirEnv::with_vars(vars, base.to_path_buf()),
        stated_home: PathBuf::new(),
        configured,
    }
}

#[test]
fn a_written_marker_round_trips_its_claim() {
    let dir = tempfile::tempdir().expect("fixture");
    mark(dir.path(), RootId::State, "/old/place");

    let marker = read_marker(dir.path()).expect("the folder says what it is");
    assert_eq!(marker.root, RootId::State);
    assert_eq!(marker.from, "/old/place");
    assert!(
        !marker.written.is_empty(),
        "a claim carries when it was made"
    );
    assert!(
        dir.path().join(MARKER_NAME).is_file(),
        "the marker sits at the top of the folder it describes"
    );
}

// A folder that says nothing is not a claim, and neither is an unreadable one:
// missing evidence answers the same way a stranger's folder does.
#[test]
fn an_absent_marker_claims_nothing() {
    let dir = tempfile::tempdir().expect("fixture");
    assert_eq!(read_marker(dir.path()), None);
    assert_eq!(read_marker(Path::new("")), None);
    assert_eq!(read_marker(&dir.path().join("never-created")), None);
}

// A marker naming a root this build does not declare is a folder nobody has
// claimed: the id is checked against the table rather than carried through.
#[test]
fn a_marker_naming_an_undeclared_root_is_no_marker() {
    let dir = tempfile::tempdir().expect("fixture");
    std::fs::write(
        dir.path().join(MARKER_NAME),
        br#"{"root":"totally-not-a-root","written":"2026-01-01T00:00:00Z"}"#,
    )
    .expect("plant the claim");
    assert_eq!(read_marker(dir.path()), None);
}

// A half-written marker is the same answer as an absent one, which is why
// writing it in place rather than replacing it atomically costs nothing.
#[test]
fn a_damaged_marker_is_no_claim() {
    let dir = tempfile::tempdir().expect("fixture");
    for body in [
        "",
        "{",
        r#"{"root":"state""#,
        "not json at all",
        r#"{"root":42}"#,
    ] {
        std::fs::write(dir.path().join(MARKER_NAME), body).expect("plant the body");
        assert_eq!(
            read_marker(dir.path()),
            None,
            "a damaged marker read as a claim: {body:?}"
        );
    }
}

// The marker travels with the folder, not the data: copying the entries into a
// second place leaves the first claiming and the second silent.
#[test]
fn a_marker_describes_its_folder_and_not_the_data_beside_it() {
    let root = tempfile::tempdir().expect("fixture");
    let left = root.path().join("left");
    let moved = root.path().join("moved");
    std::fs::create_dir_all(left.join("sessions")).expect("create the old folder");
    std::fs::create_dir_all(moved.join("sessions")).expect("create the new folder");
    mark(&left, RootId::State, "");
    std::fs::write(moved.join("sessions").join("a.jsonl"), b"x").expect("copy the data");

    assert_eq!(
        read_marker(&left).map(|marker| marker.root),
        Some(RootId::State)
    );
    assert_eq!(read_marker(&moved), None, "a copy claims nothing");
}

// The marker outranks resemblance: a folder holding this root's own entries is
// still somebody else's when its claim names another root.
#[test]
fn a_marker_decides_before_structure_does() {
    let dir = tempfile::tempdir().expect("fixture");
    mark(dir.path(), RootId::Cache, "");
    let owned = names(&["sessions", "memory"]);
    assert!(
        !holds_root(RootId::State, dir.path(), &owned),
        "a folder claiming the cache was adopted as the state root"
    );
    assert!(holds_root(RootId::Cache, dir.path(), &owned));
}

// Without a marker, structure decides: every top-level entry belongs to the root
// or the folder is not its.
#[test]
fn a_folder_holding_only_owned_entries_claims_the_root() {
    let dir = tempfile::tempdir().expect("fixture");
    assert!(holds_root(
        RootId::State,
        dir.path(),
        &names(&["sessions", "archive", MARKER_NAME])
    ));
    assert!(
        !holds_root(RootId::State, dir.path(), &names(&[])),
        "an empty folder holds nothing to be recognised by"
    );
}

// One name the root does not own is enough to refuse the whole folder, however
// much of it looks familiar.
#[test]
fn a_folder_holding_anything_else_is_not_claimed() {
    let dir = tempfile::tempdir().expect("fixture");
    assert!(!holds_root(
        RootId::State,
        dir.path(),
        &names(&["sessions", "holiday-photos"])
    ));
}

// A root that declares no entries can never be recognised this way: nothing
// distinguishes its empty folder from a stranger's.
#[test]
fn a_root_that_owns_nothing_is_never_claimed_by_structure() {
    let dir = tempfile::tempdir().expect("fixture");
    assert!(!holds_root(
        RootId::Home,
        dir.path(),
        &names(&["anything", "at all"])
    ));
}

// The marker is not a foreign entry, and what a root owns is not either: the
// refusal a person can act on names only what has to move out.
#[test]
fn foreign_entries_name_what_is_not_the_roots() {
    assert_eq!(
        foreign_entries(
            RootId::State,
            &names(&["sessions", MARKER_NAME, "holiday-photos", "memory"])
        ),
        names(&["holiday-photos"])
    );
    assert!(foreign_entries(RootId::State, &names(&["sessions"])).is_empty());
}

// A relocation done before this file existed left nothing in the folder it
// created. The launch that finds it configured records it, so the folder can be
// pointed at again if that configuration is lost.
#[test]
fn a_location_the_configuration_chose_gets_marked() {
    let base = tempfile::tempdir().expect("fixture");
    let moved = base.path().join("moved-by-an-older-build");
    std::fs::create_dir_all(moved.join("sessions")).expect("create the target");

    record_relocated_roots(&unpinned(base.path(), vec![(RootId::State, moved.clone())]));

    let marker = read_marker(&moved).expect("the configured location was not marked");
    assert_eq!(marker.root, RootId::State);
    assert_eq!(marker.from, "", "a backfilled claim records no origin");
}

// The default locations are shared, so nothing may claim them: home would then
// read as the state root, and the lock directory as the cache.
#[test]
fn a_root_sitting_at_its_default_claims_nothing() {
    let base = tempfile::tempdir().expect("fixture");
    let binding = unpinned(base.path(), Vec::new());
    for id in crate::roots::root_ids() {
        let dir = binding.dir(id);
        std::fs::create_dir_all(&dir).expect("create the default root");
    }

    record_relocated_roots(&binding);

    for id in crate::roots::root_ids() {
        assert_eq!(
            read_marker(&binding.dir(id)),
            None,
            "{id:?} claimed the folder it merely falls back to"
        );
    }
}

// A folder already marked keeps its own claim: the record of where the data came
// from is worth more than a refreshed timestamp.
#[test]
fn an_existing_marker_is_not_overwritten() {
    let base = tempfile::tempdir().expect("fixture");
    let moved = base.path().join("moved");
    std::fs::create_dir_all(&moved).expect("create the target");
    mark(&moved, RootId::State, "/where-it-was");

    record_relocated_roots(&unpinned(base.path(), vec![(RootId::State, moved.clone())]));

    let marker = read_marker(&moved).expect("the marker survived");
    assert_eq!(marker.from, "/where-it-was", "the backfill rewrote a claim");
}

// A redirected run is a scratch run, and this writes into the directory the
// production data lives in — the same rule the relocation importers follow.
#[test]
fn the_backfill_skips_when_the_roots_are_redirected_for_this_run() {
    let base = tempfile::tempdir().expect("fixture");
    let moved = base.path().join("moved");
    std::fs::create_dir_all(moved.join("sessions")).expect("create the target");
    let mut binding = unpinned(base.path(), vec![(RootId::State, moved.clone())]);
    binding.stated_home = base.path().join("scratch");

    record_relocated_roots(&binding);

    assert_eq!(read_marker(&moved), None);
}

// A configured location that does not exist is left unmarked: a claim written
// into a folder nobody can see would be a claim about nothing.
#[test]
fn a_configured_location_that_is_not_a_directory_is_not_marked() {
    let base = tempfile::tempdir().expect("fixture");
    let blocker = base.path().join("a-file");
    std::fs::write(&blocker, b"x").expect("plant the file");

    record_relocated_roots(&unpinned(
        base.path(),
        vec![(RootId::State, blocker.clone())],
    ));

    assert_eq!(read_marker(&blocker), None);
    assert_eq!(read_marker(base.path()), None);
}
