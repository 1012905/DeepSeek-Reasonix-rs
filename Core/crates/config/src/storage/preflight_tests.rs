//! The write-side preflight, against a fixture tree (Go `preflight_test.go`
//! and the preflight halves of `move_test.go`).
//!
//! The capacity probe stands behind a seam, so the refusal shapes are decided
//! without reading live disk numbers — the way `survey_tests` stands a walker
//! in for the filesystem.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::paths::{DirEnv, clean_path};
use crate::roots::{RootEnv, RootId};

use super::marker::write_marker;
use super::preflight::{HEADROOM, Plan, RefusalCode, human_bytes, plan_move, plan_move_sized};
use super::survey::{Cancel, same_dir_ignoring_case};

/// The seeded state: two transcripts and one archive, the sizes Go uses.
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

/// State seeded the way `move_test.go`'s `seedState` seeds it.
fn seed_state(home: &Path) {
    write_at(&home.join("sessions").join("a.jsonl"), 4096);
    write_at(&home.join("sessions").join("a.events.jsonl"), 2048);
    write_at(&home.join("archive").join("old.jsonl"), 1024);
}

fn codes(plan: &Plan) -> Vec<&'static str> {
    plan.refusals
        .iter()
        .map(|refusal| refusal.code.as_str())
        .collect()
}

fn detail(plan: &Plan, code: RefusalCode) -> Option<&str> {
    plan.refusals
        .iter()
        .find(|refusal| refusal.code == code)
        .map(|refusal| refusal.detail.as_str())
}

/// Plans with the disk probe stood in for, so no test reads a live volume.
fn sized_plan(binding: &RootEnv, root: RootId, target: &Path) -> Plan {
    plan_move_sized(
        binding,
        root,
        &target.to_string_lossy(),
        &Cancel::new(),
        &|_| i64::MAX,
    )
}

// The immovable roots are refused by the same preflight a panel calls, so no
// surface can route around the contract by asking for a move directly.
#[test]
fn the_immovable_roots_are_refused_before_anything_else() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    for id in [RootId::Home, RootId::Locks] {
        let plan = plan_move(&binding, id, "/anywhere", &Cancel::new());
        assert!(!plan.ok(), "{id:?} was allowed to move: {plan:?}");
        assert_eq!(
            plan.refusals[0].code,
            RefusalCode::RootImmovable,
            "{id:?} refused with {:?}",
            plan.refusals[0].code
        );
        assert_eq!(
            codes(&plan),
            vec!["root.immovable"],
            "{id:?} collected {plan:?}"
        );
    }
}

// A root the environment pins is refused with the variable named, rather than
// accepted into a configuration the environment would then override.
#[test]
fn a_pinned_root_names_the_variable_that_holds_it() {
    let dir = tempfile::tempdir().expect("fixture");
    let pinned = dir.path().join("pinned-state");
    let binding = fixture(dir.path(), &[("REASONIX_RS_STATE_HOME", &pinned)]);

    let plan = plan_move(
        &binding,
        RootId::State,
        &dir.path().join("elsewhere").to_string_lossy(),
        &Cancel::new(),
    );
    assert_eq!(codes(&plan), vec!["root.pinned"]);
    assert_eq!(
        detail(&plan, RefusalCode::RootPinned).expect("present"),
        "REASONIX_RS_STATE_HOME is set in the environment; unset it to choose a location here"
    );
}

#[test]
fn a_source_that_resolves_to_nothing_is_refused() {
    let dir = tempfile::tempdir().expect("fixture");
    let unresolved = RootEnv {
        env: DirEnv::with_vars(BTreeMap::new(), dir.path().to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    };
    let plan = plan_move(
        &unresolved,
        RootId::State,
        &dir.path().join("moved").to_string_lossy(),
        &Cancel::new(),
    );
    assert_eq!(codes(&plan), vec!["source.unresolved"]);
    assert!(plan.from.as_os_str().is_empty());
}

#[test]
fn a_blank_target_is_refused() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    let plan = plan_move(&binding, RootId::State, "   ", &Cancel::new());
    assert_eq!(codes(&plan), vec!["target.empty"]);
}

// A move to where the data already sits is not a move; the panel needs to say
// that, not copy the tree onto itself.
#[test]
fn a_target_that_is_the_source_is_refused() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    let plan = plan_move(
        &binding,
        RootId::State,
        &binding.dir(RootId::State).to_string_lossy(),
        &Cancel::new(),
    );
    assert_eq!(codes(&plan), vec!["target.same"]);
}

// One folder inside the other trips two codes, and both arrive in the one
// answer: a person choosing a location should not discover them one attempt at
// a time. Every refusal carries a sentence, not just an identity.
#[test]
fn a_target_inside_the_source_reports_every_reason_it_can_see() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    seed_state(dir.path());

    let inside = dir.path().join("sessions");
    let plan = sized_plan(&binding, RootId::State, &inside);
    assert!(!plan.ok());
    assert_eq!(
        codes(&plan),
        vec!["target.inside_source", "target.not_empty"]
    );
    for refusal in &plan.refusals {
        assert!(
            !refusal.detail.trim().is_empty(),
            "refusal {:?} carries no sentence for a reader",
            refusal.code
        );
    }
}

// The other nesting direction: reclaiming a source that sits inside the target
// would delete the destination with it.
#[test]
fn a_source_inside_the_target_is_refused() {
    let dir = tempfile::tempdir().expect("fixture");
    let outer = dir.path().join("outer");
    let inner = outer.join("state-data");
    write_at(&inner.join("sessions").join("a.jsonl"), 64);

    let mut storage = BTreeMap::new();
    storage.insert("state".to_owned(), inner.to_string_lossy().into_owned());
    let binding = fixture(dir.path(), &[]).with_storage(&storage);

    let plan = sized_plan(&binding, RootId::State, &outer);
    assert!(
        codes(&plan).contains(&"source.inside_target"),
        "refusals = {:?}",
        codes(&plan)
    );
}

// A path still being typed plans as well as one already created, and planning
// it creates nothing: the probe walks up to the nearest real folder and the
// refusal to go further is that folder's own writability, not a mkdir.
#[test]
fn a_target_still_being_typed_plans_and_creates_nothing() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    seed_state(dir.path());
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("deep").join("er").join("moved");

    let probed = RefCell::new(Vec::new());
    let plan = plan_move_sized(
        &binding,
        RootId::State,
        &target.to_string_lossy(),
        &Cancel::new(),
        &|path| {
            probed.borrow_mut().push(path.to_path_buf());
            i64::MAX
        },
    );

    assert!(plan.ok(), "a writable parent was refused: {plan:?}");
    assert_eq!(
        fs::read_dir(base.path()).expect("base").count(),
        0,
        "planning left entries under the target's base"
    );
    assert_eq!(
        *probed.borrow(),
        vec![base.path().to_path_buf()],
        "free space was not read from the nearest existing folder"
    );
    assert_eq!(plan.bytes, SEEDED_BYTES, "plan = {plan:?}");
    assert_eq!(plan.files, 3);
    assert_eq!(plan.need, SEEDED_BYTES + HEADROOM);
    assert!(!plan.adopt);
    assert_eq!(plan.stays, 0);
}

// A target under a regular file has nowhere to be probed; the refusal names
// the file, and the planning pass changed nothing.
#[test]
fn a_target_under_a_regular_file_is_refused() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    seed_state(dir.path());
    let base = tempfile::tempdir().expect("target base");
    let plain = base.path().join("plain");
    write_at(&plain, 16);

    let plan = plan_move(
        &binding,
        RootId::State,
        &plain.join("moved").to_string_lossy(),
        &Cancel::new(),
    );
    assert!(!plan.ok());
    assert_eq!(codes(&plan), vec!["target.unwritable"]);
    assert!(
        detail(&plan, RefusalCode::TargetUnwritable)
            .expect("present")
            .contains("is a file, not a folder")
    );
    assert_eq!(fs::read_dir(base.path()).expect("base").count(), 1);
}

// A target holding files this root does not own is refused by name, saying
// both what is in the way and what would have made it adoptable.
#[test]
fn a_full_target_is_refused_by_name() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    seed_state(dir.path());
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("taken");
    for name in ["sessions", "cache", "config.toml"] {
        write_at(&target.join(name).join("f"), 8);
    }

    let plan = sized_plan(&binding, RootId::State, &target);
    let detail = detail(&plan, RefusalCode::TargetNotEmpty).expect("a not_empty refusal");
    assert!(detail.contains("cache"), "{detail}");
    assert!(detail.contains("config.toml"), "{detail}");
    assert!(detail.contains("sessions"), "{detail}");
    assert_eq!(detail.matches("cache").count(), 1, "{detail}");
    assert!(detail.contains("does not own"), "{detail}");
    assert!(!plan.adopt);
}

// Too-small is decided on the plan's own need, and the sentence carries both
// numbers so the shortfall is visible without recomputing it.
#[test]
fn a_drive_that_cannot_hold_the_move_is_refused_with_the_shortfall() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    seed_state(dir.path());
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");

    let plan = plan_move_sized(
        &binding,
        RootId::State,
        &target.to_string_lossy(),
        &Cancel::new(),
        &|_| 100_000,
    );
    assert_eq!(codes(&plan), vec!["target.too_small"]);
    assert_eq!(
        detail(&plan, RefusalCode::TargetTooSmall).expect("present"),
        "that drive has 97.7 KB free; the move needs 256 MB"
    );
    assert_eq!(plan.free, 100_000);
}

// Zero free answers "nobody measured", not "there is nothing": an OS that
// refuses the question must not turn into a refusal of the move.
#[test]
fn an_unmeasurable_volume_is_not_a_refusal() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    seed_state(dir.path());
    let base = tempfile::tempdir().expect("target base");

    let plan = plan_move_sized(
        &binding,
        RootId::State,
        &base.path().join("moved").to_string_lossy(),
        &Cancel::new(),
        &|_| 0,
    );
    assert!(plan.ok(), "unknown free space refused the move: {plan:?}");
    assert_eq!(plan.free, 0);
}

// A folder that already holds this root's own entries is not a stranger's:
// the plan proposes to point at it, and reports what that leaves behind.
#[test]
fn a_folder_holding_this_roots_data_is_planned_as_an_adopt() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    seed_state(dir.path());
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");
    write_at(&target.join("sessions").join("kept.jsonl"), 8);

    let plan = sized_plan(&binding, RootId::State, &target);
    assert!(plan.ok(), "{plan:?}");
    assert!(plan.adopt, "this folder was not read as this root's own");
    // The copy is the pointer alone, so the need is the headroom; the sizes
    // describe what is adopted at the destination, not what is left behind.
    assert_eq!(plan.need, HEADROOM);
    assert_eq!((plan.bytes, plan.files), (8, 1), "{plan:?}");
    assert_eq!(plan.stays, SEEDED_BYTES, "what stays must be reported");
}

// A folder whose only content is a stale marker holds no data, so it is an
// empty target — adopting it would point the runtime at nothing.
#[test]
fn a_folder_holding_only_a_stale_marker_reads_as_empty() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    seed_state(dir.path());
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("stale");
    fs::create_dir_all(&target).expect("create target");
    write_marker(&target, RootId::State, "").expect("write marker");

    let plan = sized_plan(&binding, RootId::State, &target);
    assert!(plan.ok(), "{plan:?}");
    assert!(!plan.adopt, "an empty folder was adopted on a stale marker");
}

// The plan's destination arrives cleaned the way every other root does, and a
// trailing separator or dot-component is the same folder.
#[test]
fn the_plan_cleans_the_target() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    let base = tempfile::tempdir().expect("target base");
    let target = base.path().join("moved");
    let messy = format!("{}{}.", target.to_string_lossy(), std::path::MAIN_SEPARATOR);

    let plan = plan_move(&binding, RootId::State, &messy, &Cancel::new());
    assert!(
        same_dir_ignoring_case(&plan.to, &target),
        "plan.to = {:?}",
        plan.to
    );
    assert_eq!(plan.to, clean_path(&target));
}

// The ten dotted codes are the wire identity a caller branches on; a rename
// here is a contract break, so the whole set is pinned in one place.
#[test]
fn the_wire_spellings_are_the_reference_codes() {
    let cases = [
        (RefusalCode::RootImmovable, "root.immovable"),
        (RefusalCode::RootPinned, "root.pinned"),
        (RefusalCode::SourceUnresolved, "source.unresolved"),
        (RefusalCode::TargetEmpty, "target.empty"),
        (RefusalCode::TargetSame, "target.same"),
        (RefusalCode::TargetInsideSource, "target.inside_source"),
        (RefusalCode::SourceInsideTarget, "source.inside_target"),
        (RefusalCode::TargetUnwritable, "target.unwritable"),
        (RefusalCode::TargetNotEmpty, "target.not_empty"),
        (RefusalCode::TargetTooSmall, "target.too_small"),
    ];
    let mut seen = std::collections::HashSet::new();
    for (code, spelling) in cases {
        assert_eq!(code.as_str(), spelling);
        assert!(seen.insert(spelling), "duplicate wire spelling {spelling}");
    }
    assert_eq!(seen.len(), 10);
}

#[test]
fn sizes_render_the_way_the_panel_does() {
    assert_eq!(human_bytes(0), "0 B");
    assert_eq!(human_bytes(512), "512 B");
    assert_eq!(human_bytes(1023), "1023 B");
    assert_eq!(human_bytes(1024), "1.0 KB");
    assert_eq!(human_bytes(1536), "1.5 KB");
    assert_eq!(human_bytes(256 << 20), "256 MB");
    assert_eq!(human_bytes(1024i64.pow(5)), "1.0 PB");
}
