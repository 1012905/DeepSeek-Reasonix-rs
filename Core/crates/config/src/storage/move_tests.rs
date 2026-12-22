//! The write half against a fixture tree: the move itself, the journal that
//! witnesses it, and the adopt that skips the copy (Go `move_test.go`,
//! `move_live_test.go`, and `adopt_test.go`).
//!
//! The capacity probe rides a seam (huge free) so no test refuses on live disk
//! numbers; the commit leg is guarded because `set_storage_dir` rules on the
//! *process* binding: under an ambient pin the write refuses by design, and
//! `roots.rs`' relocation round-trip test skips for the same reason.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::model::Config;
use crate::paths::DirEnv;
use crate::render_scope::{RenderScope, render_toml_for_scope};
use crate::roots::{RootEnv, RootId, STATE_ROOT_ENTRIES};

use super::marker::{MARKER_NAME, now, read_marker};
use super::r#move::{MoveError, Progress, commit_location, move_root};
use super::move_journal::{Journal, Phase, pending_move, write_journal};
use super::preflight::{HEADROOM, Plan, RefusalCode, plan_move_sized};
use super::survey::{Cancel, same_dir_ignoring_case};

const SEEDED_BYTES: i64 = 4096 + 2048 + 1024;

fn fixture(home: &Path, extra: &[(&str, &Path)]) -> RootEnv {
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    let lossy = home.to_string_lossy().into_owned();
    for (name, value) in [
        ("REASONIX_RS_HOME", lossy.as_str()),
        ("HOME", lossy.as_str()),
        ("USERPROFILE", lossy.as_str()),
        ("XDG_CACHE_HOME", lossy.as_str()),
        ("LOCALAPPDATA", lossy.as_str()),
    ] {
        vars.insert((*name).to_owned(), (*value).to_owned());
    }
    for (name, value) in extra {
        vars.insert((*name).to_owned(), value.to_string_lossy().into_owned());
    }
    RootEnv {
        env: DirEnv::with_vars(vars, home.to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    }
}

fn write_at(path: &Path, size: usize) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, vec![b'0'; size]).expect("write fixture file");
}

fn seed_state(home: &Path) {
    write_at(&home.join("sessions").join("a.jsonl"), 4096);
    write_at(&home.join("sessions").join("a.events.jsonl"), 2048);
    write_at(&home.join("archive").join("old.jsonl"), 1024);
}

fn sized_plan(binding: &RootEnv, root: RootId, target: &Path) -> Plan {
    plan_move_sized(
        binding,
        root,
        &target.to_string_lossy(),
        &Cancel::new(),
        &|_| i64::MAX,
    )
}

/// The home as it reads after whatever the move committed: a fresh load of the
/// configuration rebound the way a launch would, which is what proves the
/// pointer and the disk agree.
fn rebound(home: &Path) -> RootEnv {
    let loaded = Config::load_for_edit(home.join("config.toml"));
    fixture(home, &[]).with_storage(&loaded.storage)
}

/// Whether the environment of this run pins the roots the fixtures relocate;
/// under a pin the commit refuses by design (the guard `roots.rs` uses).
fn state_pinned() -> bool {
    ambient_pinned(&["REASONIX_RS_HOME", "REASONIX_RS_STATE_HOME"])
}

fn cache_pinned() -> bool {
    ambient_pinned(&["REASONIX_RS_CACHE_HOME"]) || state_pinned()
}

fn ambient_pinned(names: &[&str]) -> bool {
    names.iter().any(|name| {
        std::env::var(name)
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
    })
}

fn append_byte(path: &Path) {
    let mut file = OpenOptions::new()
        .append(true)
        .open(path)
        .expect("append to fixture file");
    file.write_all(b"x").expect("append byte");
}

/// Consecutive reports of one phase collapse, so a test can read the sequence
/// the journal is supposed to witness.
fn phases(progress: &[Progress]) -> Vec<Phase> {
    let mut out: Vec<Phase> = Vec::new();
    for report in progress {
        if out.last() != Some(&report.phase) {
            out.push(report.phase);
        }
    }
    out
}

fn carried_len(target: &Path, rel: &[&str]) -> u64 {
    let mut path = target.to_path_buf();
    for part in rel {
        path = path.join(part);
    }
    fs::symlink_metadata(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .len()
}

fn absent(path: &Path) {
    assert!(
        fs::symlink_metadata(path).is_err(),
        "{} exists, want gone",
        path.display()
    );
}

// The whole point of the sequence: the copy is proved, the configuration then
// points at it, and the original is only reclaimed after both — and the next
// read of the roots agrees with what the disk now says.
#[test]
fn a_move_copies_verifies_commits_and_reclaims() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    let plan = sized_plan(&binding, RootId::State, &target);
    let mut progress = Vec::new();
    move_root(&binding, &plan, &Cancel::new(), &mut |p| {
        progress.push(p.clone())
    })
    .expect("move");

    assert_eq!(
        phases(&progress),
        vec![
            Phase::Copying,
            Phase::Verifying,
            Phase::Committed,
            Phase::Done
        ]
    );
    assert!(
        same_dir_ignoring_case(&rebound(home).dir(RootId::State), &target),
        "the next read disagrees with the disk"
    );
    assert_eq!(carried_len(&target, &["sessions", "a.jsonl"]), 4096);
    assert_eq!(carried_len(&target, &["sessions", "a.events.jsonl"]), 2048);
    assert_eq!(carried_len(&target, &["archive", "old.jsonl"]), 1024);
    absent(&home.join("sessions"));
    absent(&home.join("archive"));
    assert!(
        pending_move(&binding).is_none(),
        "a finished move left a claim"
    );
    absent(&home.join("storage-move.json"));
}

// Before the commit nothing has changed. A cancelled move must leave the
// runtime reading exactly what it read before, whatever bytes were copied —
// and it leaves the journal that makes the copy resumable.
#[test]
fn a_cancelled_move_changes_nothing_but_its_own_claim() {
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    let plan = sized_plan(&binding, RootId::State, &target);
    let cancel = Cancel::new();
    cancel.cancel();
    let error = move_root(&binding, &plan, &cancel, &mut |_| {
        unreachable!("a pre-cancelled move reports nothing")
    });
    assert_eq!(error, Err(MoveError::Interrupted));
    assert!(
        same_dir_ignoring_case(&rebound(home).dir(RootId::State), home),
        "state moved despite the cancel"
    );
    assert_eq!(carried_len(home, &["sessions", "a.jsonl"]), 4096);
    let journal = pending_move(&binding).expect("the interrupted move is pending");
    assert_eq!(journal.root, RootId::State);
    assert_eq!(journal.phase, Phase::Copying);
    assert!(same_dir_ignoring_case(&journal.to, &target));
    assert!(!journal.started.is_empty(), "the claim is stamped");
}

// A target holding a stranger's files is refused — unless the journal says an
// interrupted move of this very root put them there, which is what makes the
// copy restartable without letting it merge into somebody's documents.
#[test]
fn only_a_journalled_move_may_resume_into_a_strangers_folder() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");
    write_at(&target.join("tax-returns").join("2025.pdf"), 4096);

    let refused = sized_plan(&binding, RootId::State, &target);
    assert!(
        refused
            .refusals
            .iter()
            .any(|r| r.code == RefusalCode::TargetNotEmpty),
        "a stranger's folder was accepted without a journal: {refused:?}"
    );

    // The journal an interrupted first run would have left.
    let mut journal = Journal {
        root: RootId::State,
        from: home.to_path_buf(),
        to: target.clone(),
        phase: Phase::Copying,
        started: now(),
        updated: String::new(),
    };
    write_journal(&binding, &mut journal).expect("write journal");

    let resumed = sized_plan(&binding, RootId::State, &target);
    assert!(resumed.ok(), "the journalled move was refused: {resumed:?}");
    move_root(&binding, &resumed, &Cancel::new(), &mut |_| {}).expect("resume");

    assert!(same_dir_ignoring_case(
        &rebound(home).dir(RootId::State),
        &target
    ));
    assert_eq!(carried_len(&target, &["tax-returns", "2025.pdf"]), 4096);
    assert_eq!(carried_len(&target, &["sessions", "a.jsonl"]), 4096);
    assert!(pending_move(&binding).is_none());
}

// A move only takes what its root owns. State shares a folder with home, so a
// move of the transcripts must leave the configuration and the credentials
// exactly where they were.
#[test]
fn a_shared_root_move_leaves_its_neighbour_alone() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    fs::write(home.join("config.toml"), b"default_model = \"a/b\"\n").expect("write config");
    fs::write(home.join(".env"), b"KEY=secret\n").expect("write credentials");
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    let plan = sized_plan(&binding, RootId::State, &target);
    move_root(&binding, &plan, &Cancel::new(), &mut |_| {}).expect("move");

    let kept = fs::read_to_string(home.join("config.toml")).expect("config stays at home");
    assert!(kept.contains("default_model"), "{kept}");
    assert_eq!(
        fs::read(home.join(".env")).expect("credentials stay at home"),
        b"KEY=secret\n"
    );
    absent(&target.join("config.toml"));
    absent(&target.join(".env"));
    assert_eq!(carried_len(&target, &["sessions", "a.jsonl"]), 4096);
}

// The journal is the record of an unfinished move; a finished one has to stop
// claiming, or the next launch hunts for something to resume.
#[test]
fn the_journal_is_cleared_only_when_the_move_is_done() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    assert!(
        pending_move(&binding).is_none(),
        "a fresh home reports a pending move"
    );

    let base = tempfile::tempdir().expect("target base");
    let plan = sized_plan(&binding, RootId::State, &base.path().join("moved"));
    move_root(&binding, &plan, &Cancel::new(), &mut |_| {}).expect("move");
    assert!(
        pending_move(&binding).is_none(),
        "a finished move left a journal"
    );
}

// The sidebar's remembered project list is a file at the top of the state
// root. A move that carries sessions but not the list leaves every transcript
// on disk and none of them reachable.
#[test]
fn the_move_carries_the_remembered_project_list() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let list = home.join("serve-workspaces.json");
    fs::write(&list, br#"{"paths":["D:\\work\\app"]}"#).expect("write project list");
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    let plan = sized_plan(&binding, RootId::State, &target);
    move_root(&binding, &plan, &Cancel::new(), &mut |_| {}).expect("move");
    assert_eq!(
        fs::read(target.join("serve-workspaces.json")).expect("list carried"),
        br#"{"paths":["D:\\work\\app"]}"#
    );
}

// Every top-level entry the state root owns travels with it: a move that left
// standing instructions or memory behind would read as them being deleted.
#[test]
fn the_move_carries_every_owned_entry() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    for name in STATE_ROOT_ENTRIES {
        if Path::new(name).extension().is_some() {
            write_at(&home.join(name), 8);
        } else {
            write_at(&home.join(name).join("f"), 8);
        }
    }
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    let plan = sized_plan(&binding, RootId::State, &target);
    move_root(&binding, &plan, &Cancel::new(), &mut |_| {}).expect("move");
    for name in STATE_ROOT_ENTRIES {
        assert!(
            fs::symlink_metadata(target.join(name)).is_ok(),
            "{name} was not carried"
        );
    }
}

// The sandbox's grant record travels with the state root. Left behind, the
// record is gone while the permission entries it lists stay on the folders,
// and nothing would ever take them back.
#[test]
fn the_move_carries_the_sandbox_grant_record_intact() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    let record = home.join("sandbox").join("windows-grants.json");
    const BODY: &[u8] = br#"{"version":1,"sid":"S-1-5-21-1-2-3-12345","roots":[]}"#;
    fs::create_dir_all(record.parent().expect("parent")).expect("mkdir");
    fs::write(&record, BODY).expect("write record");
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    let plan = sized_plan(&binding, RootId::State, &target);
    move_root(&binding, &plan, &Cancel::new(), &mut |_| {}).expect("move");
    assert_eq!(
        fs::read(target.join("sandbox").join("windows-grants.json")).expect("record carried"),
        BODY
    );
}

// The report this exists for: a Studio whose configuration came back without
// the relocation still had every byte of it on the other drive, and the only
// way back was refused because that folder was — correctly — not empty.
#[test]
fn a_folder_holding_this_root_is_pointed_at_rather_than_refused() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    let first = sized_plan(&binding, RootId::State, &target);
    move_root(&binding, &first, &Cancel::new(), &mut |_| {}).expect("move");

    // What losing the pointer looks like: the data is still there, the
    // configuration no longer names it.
    commit_location(&binding, RootId::State, Path::new("")).expect("clear the pointer");
    assert!(same_dir_ignoring_case(
        &rebound(home).dir(RootId::State),
        home
    ));

    let back = sized_plan(&binding, RootId::State, &target);
    assert!(back.ok(), "pointing back at the data was refused: {back:?}");
    assert!(back.adopt, "the plan proposed to copy data already there");
    assert!(
        back.bytes > 0 && back.files > 0,
        "the plan describes nothing to adopt: {back:?}"
    );

    let mut progress = Vec::new();
    move_root(&binding, &back, &Cancel::new(), &mut |p| {
        progress.push(p.clone())
    })
    .expect("adopt");
    assert!(phases(&progress).contains(&Phase::Adopting), "{progress:?}");
    assert!(same_dir_ignoring_case(
        &rebound(home).dir(RootId::State),
        &target
    ));
    assert_eq!(carried_len(&target, &["sessions", "a.jsonl"]), 4096);
}

// An adopt copies nothing and deletes nothing, so whatever the runtime wrote
// at the default location while the pointer was lost is still there
// afterwards — and the plan says how much of it there is.
#[test]
fn an_adopt_leaves_the_old_location_alone_and_says_so() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");
    write_at(&target.join("sessions").join("old.jsonl"), 4096);
    seed_state(home);

    let plan = sized_plan(&binding, RootId::State, &target);
    assert!(
        plan.adopt,
        "a folder holding only this root's entries was not adopted: {plan:?}"
    );
    assert_eq!(
        plan.stays, SEEDED_BYTES,
        "what stays must be reported, not lost"
    );

    move_root(&binding, &plan, &Cancel::new(), &mut |_| {}).expect("adopt");
    assert_eq!(carried_len(home, &["sessions", "a.jsonl"]), 4096);
    assert_eq!(carried_len(&target, &["sessions", "old.jsonl"]), 4096);
    assert!(same_dir_ignoring_case(
        &rebound(home).dir(RootId::State),
        &target
    ));
}

// A root with sole occupancy declares no entries, so nothing but the marker
// can tell its folder from any other. A move writes one; that is what makes
// the cache adoptable too.
#[test]
fn a_marked_folder_is_adoptable_for_a_root_that_declares_no_entries() {
    if cache_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    write_at(&home.join("cache").join("catalog.json"), 2048);
    commit_location(&binding, RootId::Cache, &home.join("cache")).expect("point the cache");

    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved-cache");
    let plan = sized_plan(&binding, RootId::Cache, &target);
    move_root(&binding, &plan, &Cancel::new(), &mut |_| {}).expect("move the cache");
    let marker = read_marker(&target).expect("the moved cache says what it is");
    assert_eq!(marker.root, RootId::Cache);

    commit_location(&binding, RootId::Cache, Path::new("")).expect("clear the pointer");
    let back = sized_plan(&binding, RootId::Cache, &target);
    assert!(
        back.adopt,
        "a folder carrying this root's marker was not adopted: {back:?}"
    );
}

// The marker names a location, so it must never travel with the data: one at
// a destination has to mean the copy that landed there finished, and one at a
// place the root has left would claim to hold what is no longer in it.
#[test]
fn the_marker_stays_with_the_location_rather_than_the_data() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let first_base = tempfile::tempdir().expect("first base");
    let second_base = tempfile::tempdir().expect("second base");
    let first = first_base.path().join("first");
    let second = second_base.path().join("second");

    let plan = sized_plan(&binding, RootId::State, &first);
    move_root(&binding, &plan, &Cancel::new(), &mut |_| {}).expect("first move");
    let after = rebound(home);
    let plan = sized_plan(&after, RootId::State, &second);
    move_root(&after, &plan, &Cancel::new(), &mut |_| {}).expect("second move");

    assert!(
        read_marker(&first).is_none(),
        "the vacated folder still claims this root"
    );
    let marker = read_marker(&second).expect("the current folder does not claim the root");
    assert_eq!(marker.root, RootId::State);
    for entry in fs::read_dir(second.join("sessions")).expect("moved sessions") {
        let entry = entry.expect("entry");
        assert_ne!(
            entry.file_name().to_string_lossy(),
            MARKER_NAME,
            "the marker was copied into the data it describes"
        );
    }
}

// The runtime keeps writing to the old location until it restarts, so a file
// written after the copy was proved exists nowhere else and is not deleted.
#[test]
fn a_file_written_after_the_proof_survives_the_reclaim() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let stale = home.join("sessions").join("a.jsonl");
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    let plan = sized_plan(&binding, RootId::State, &target);
    let mut detail = String::new();
    move_root(&binding, &plan, &Cancel::new(), &mut |p| {
        if p.phase == Phase::Committed {
            append_byte(&stale);
        }
        if p.phase == Phase::Done {
            detail = p.detail.clone();
        }
    })
    .expect("move");

    assert_eq!(carried_len(home, &["sessions", "a.jsonl"]), 4097);
    assert!(
        detail.contains("kept instead of deleted"),
        "done detail = {detail:?}"
    );
    // The record stays, stamped done: the claim ended, the account did not.
    assert!(pending_move(&binding).is_none());
    assert!(fs::metadata(home.join("storage-move.json")).is_ok());
    assert!(same_dir_ignoring_case(
        &rebound(home).dir(RootId::State),
        &target
    ));
}

// Proving the copy walks every file, and a person watching a large move has
// to see that pass advance rather than a single frozen message.
#[test]
fn verifying_reports_progress_file_by_file() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let base = tempfile::tempdir().expect("target base");

    let plan = sized_plan(&binding, RootId::State, &base.path().join("moved"));
    let mut verifying: Vec<Progress> = Vec::new();
    move_root(&binding, &plan, &Cancel::new(), &mut |p| {
        if p.phase == Phase::Verifying {
            verifying.push(p.clone());
        }
    })
    .expect("move");

    assert!(
        verifying.len() >= 3,
        "verifying reported {} times for 3 files",
        verifying.len()
    );
    let last = verifying.last().expect("verifying ran");
    assert_eq!(last.files, 3, "last verifying report = {last:?}");
    assert!(last.bytes >= 3 * 2048, "last verifying report = {last:?}");
}

// A running process writes to the old location while it is copied. What it
// wrote after the first pass is copied again instead of failing the move.
#[test]
fn writes_during_the_copy_are_caught_up_before_the_commit() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    write_at(&home.join("sessions").join("b.jsonl"), 2048);
    let files = [
        home.join("sessions").join("a.jsonl"),
        home.join("sessions").join("b.jsonl"),
        home.join("archive").join("old.jsonl"),
    ];
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    let plan = sized_plan(&binding, RootId::State, &target);
    let wrote = Cell::new(false);
    move_root(&binding, &plan, &Cancel::new(), &mut |p| {
        if p.phase == Phase::Verifying && p.detail.is_empty() && !wrote.get() {
            wrote.set(true);
            for file in &files {
                append_byte(file);
            }
            write_at(&home.join("sessions").join("new.jsonl"), 512);
        }
    })
    .expect("a move over a source that changed mid-copy failed");

    for (rel, caught_up) in [
        (["sessions", "a.jsonl"].as_slice(), 4097usize),
        (["sessions", "b.jsonl"].as_slice(), 2049),
        (["archive", "old.jsonl"].as_slice(), 1025),
    ] {
        let path = target.join(rel[0]).join(rel[1]);
        let mut got = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(got.len(), caught_up, "{path:?} holds {} bytes", got.len());
        assert_eq!(got.pop(), Some(b'x'), "{path:?} lost the late byte");
    }
    assert_eq!(carried_len(&target, &["sessions", "new.jsonl"]), 512);
}

// A source that never stops changing is a refusal with an identity, and it
// changes nothing: the runtime stays on the data it has.
#[test]
fn a_source_that_never_settles_refuses_the_move() {
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    write_at(&home.join("sessions").join("b.jsonl"), 2048);
    // Every file the proof walks is written on: a file nobody touches reads as
    // settled in an odd round, and which file is walked first is this OS's
    // readdir order, so a shorter set would pin a directory listing.
    let files = [
        home.join("sessions").join("a.jsonl"),
        home.join("sessions").join("a.events.jsonl"),
        home.join("sessions").join("b.jsonl"),
        home.join("archive").join("old.jsonl"),
    ];
    let base = tempfile::tempdir().expect("target base");

    let plan = sized_plan(&binding, RootId::State, &base.path().join("moved"));
    let error = move_root(&binding, &plan, &Cancel::new(), &mut |p| {
        if p.phase == Phase::Verifying && p.detail.is_empty() {
            for file in &files {
                append_byte(file);
            }
        }
    })
    .expect_err("a source that never settles must not commit");
    // Directory order within an entry is not promised, so the first stale name
    // is pinned to its shape, not its spelling.
    let MoveError::SourceChanging { stale, first } = error else {
        panic!("a never-settling source failed with {error:?}");
    };
    assert_eq!(stale, 3);
    let first = first.replace('\\', "/");
    assert!(first.starts_with("sessions/"), "{first}");
    assert!(first.ends_with(".jsonl"), "{first}");
    assert!(
        same_dir_ignoring_case(&rebound(home).dir(RootId::State), home),
        "state moved for a refused move"
    );
    assert!(
        fs::metadata(&files[0]).is_ok(),
        "the source was touched by a refused move"
    );
}

// A refusal stops the move before it writes a byte, claims a journal, or
// touches the configuration — the collect-all plan is the whole answer.
#[test]
fn a_refused_plan_moves_nothing() {
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("taken");
    write_at(&target.join("letters").join("q.txt"), 4096);

    let plan = sized_plan(&binding, RootId::State, &target);
    let error = move_root(&binding, &plan, &Cancel::new(), &mut |_| {
        unreachable!("a refused plan reports no progress")
    })
    .expect_err("a refused plan moved");
    let MoveError::Refused { code, detail } = error else {
        panic!("a refusal reported {error:?}, not the planned refusal");
    };
    assert_eq!(code, RefusalCode::TargetNotEmpty);
    assert!(!detail.is_empty());
    assert!(
        pending_move(&binding).is_none(),
        "a refusal journaled a move"
    );
    assert_eq!(carried_len(&target, &["letters", "q.txt"]), 4096);
    absent(&target.join(MARKER_NAME));
    absent(&home.join("config.toml"));
    assert_eq!(carried_len(home, &["sessions", "a.jsonl"]), 4096);
}

// A crash between copy and commit leaves a claim and possibly no source at
// all: finishing it is the pointer alone, and the launch must read the new
// location, not keep falling back to the old one.
#[test]
fn a_crash_shaped_claim_completes_on_the_pointer_alone() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    // The journal of a run interrupted mid-copy, and a source the same run
    // already reclaimed — the shape a half-deleted tree leaves behind.
    let mut journal = Journal {
        root: RootId::State,
        from: home.to_path_buf(),
        to: target.clone(),
        phase: Phase::Copying,
        started: now(),
        updated: String::new(),
    };
    write_journal(&binding, &mut journal).expect("write journal");
    fs::remove_dir_all(home.join("sessions")).expect("drop source sessions");
    fs::remove_dir_all(home.join("archive")).expect("drop source archive");

    let plan = sized_plan(&binding, RootId::State, &target);
    assert!(plan.ok(), "the claim did not unlock the target: {plan:?}");
    move_root(&binding, &plan, &Cancel::new(), &mut |_| {}).expect("finish the move");

    assert!(same_dir_ignoring_case(
        &rebound(home).dir(RootId::State),
        &target
    ));
    assert!(
        read_marker(&target).is_some(),
        "the completed folder claims nothing"
    );
    assert!(pending_move(&binding).is_none());
}

// A link is not data this root declared: carrying it would write through the
// alias to wherever it points, outside the tree the journal speaks for.
#[cfg(unix)]
#[test]
fn a_link_in_the_data_is_not_carried() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let outside = dir.path().join("outside.bin");
    write_at(&outside, 64);
    std::os::unix::fs::symlink(&outside, home.join("sessions").join("link.jsonl"))
        .expect("symlink");
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    let plan = sized_plan(&binding, RootId::State, &target);
    move_root(&binding, &plan, &Cancel::new(), &mut |_| {}).expect("move");

    let names: Vec<String> = fs::read_dir(target.join("sessions"))
        .expect("moved sessions")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(!names.iter().any(|name| name == "link.jsonl"), "{names:?}");
    assert_eq!(
        carried_len(&outside, &[]),
        64,
        "the link's target was disturbed"
    );
}

// Planning a target nobody created yet is safe; committing one is not a plan
// any more, and the tree it builds lands at the full depth.
#[test]
fn the_move_creates_the_target_itself() {
    if state_pinned() {
        return;
    }
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    seed_state(home);
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("a").join("b").join("moved");

    let plan = sized_plan(&binding, RootId::State, &target);
    move_root(&binding, &plan, &Cancel::new(), &mut |_| {})
        .expect("move into a folder that did not exist");
    assert_eq!(carried_len(&target, &["sessions", "a.jsonl"]), 4096);
}

// The journal is the only witness a launch has, so its rejections are the
// claim rule: "" and "done" ended a move, garbage proves nothing, and a phase
// this build never saw keeps its claim rather than stranding the copy.
#[test]
fn the_journal_keeps_every_claim_that_could_still_be_live() {
    let dir = tempfile::tempdir().expect("fixture");
    let home = dir.path();
    let binding = fixture(home, &[]);
    let path = home.join("storage-move.json");
    let target = home.join("elsewhere");
    // Built with serde, not a format string: a Windows path is not a legal
    // hand-escaped JSON value.
    let record = |root: &str, phase: &str| {
        serde_json::json!({
            "root": root,
            "from": home.display().to_string(),
            "to": target.display().to_string(),
            "phase": phase,
            "started": "s",
            "updated": "u",
        })
        .to_string()
    };

    for (phase, live) in [
        ("copying", true),
        ("verifying", true),
        ("committed", true),
        ("adopting", true),
        ("waddling", true),
        ("", false),
        ("done", false),
    ] {
        fs::write(&path, record("state", phase)).expect("write record");
        let pending = pending_move(&binding);
        assert_eq!(
            pending.is_some(),
            live,
            "phase {phase:?} read as {pending:?}"
        );
        if phase == "waddling" {
            assert_eq!(pending.expect("live").phase, Phase::Unrecorded);
        }
    }
    fs::write(&path, record("no-such-root", "copying")).expect("write record");
    assert!(
        pending_move(&binding).is_none(),
        "an undeclared root claims nothing"
    );
    fs::write(&path, "not json at all").expect("write garbage");
    assert!(
        pending_move(&binding).is_none(),
        "garbage proves nothing, in either direction"
    );

    // The headroom the plan needs is the reference's constant, in bytes.
    assert_eq!(HEADROOM, 256 << 20);
}

// A project checkout must not be able to redirect where this machine keeps its
// data (`storage_roots_test.go:217`): the commit's [storage] table is written
// to the user file and rendered by nothing else.
#[test]
fn a_project_render_carries_no_storage_table() {
    let mut config = Config::default();
    config
        .storage
        .insert("state".to_owned(), "/from/the/repo".to_owned());
    let project = render_toml_for_scope(&config, RenderScope::Project, "");
    assert!(
        !project.contains("[storage]"),
        "project scope rendered a storage section:\n{project}"
    );
    let user = render_toml_for_scope(&config, RenderScope::User, "");
    assert!(
        user.contains("state = \"/from/the/repo\""),
        "user scope dropped the relocation table:\n{user}"
    );
}
