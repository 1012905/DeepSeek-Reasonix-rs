//! The updater's behaviour table, ported from Go `skillupdate_test.go`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{TimeZone, Utc};

use super::*;
use crate::skilllock::{self, Entry};

/// The workspace scratch convention: a repo-local target directory, so a test
/// that writes real trees lands nowhere inside a source tree.
fn scratch(tag: &str) -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(&format!(".tmpupd-{tag}"))
        .tempdir_in(&base)
        .expect("create test temp dir")
}

fn put(dir: &Path, rel: &str, body: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
    std::fs::write(&path, body).expect("write file");
    path
}

fn read(dir: &Path, rel: &str) -> String {
    std::fs::read_to_string(dir.join(rel)).expect("read file")
}

const SKILL_V1: &str = "---\nname: mine\ndescription: d\n---\nv1\n";
const SKILL_V2: &str = "---\nname: mine\ndescription: d\n---\nv2\n";

/// Lays down a recorded copy the way an install does: the same files in the
/// source and in the skills folder, and a lock entry holding their digest.
fn install(tag: &str) -> (Updater, tempfile::TempDir, tempfile::TempDir, PathBuf) {
    let home = scratch(&format!("{tag}-home"));
    let src = scratch(&format!("{tag}-src"));
    let installed = home.path().join("skills").join("mine");
    for dir in [src.path().to_path_buf(), installed.clone()] {
        put(&dir, "SKILL.md", SKILL_V1);
        put(&dir, "scripts/run.sh", "echo one\n");
    }
    let digest = skilllock::digest(src.path()).expect("digest");
    skilllock::record(
        home.path(),
        Entry {
            name: "mine".to_owned(),
            scope: "global".to_owned(),
            source: src.path().to_string_lossy().into_owned(),
            mode: "copy".to_owned(),
            digest,
            installed_at: Utc
                .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
                .unwrap()
                .fixed_offset(),
        },
    )
    .expect("record");
    let mut updater = Updater::new(home.path().to_path_buf());
    updater.record_retry_pause = Duration::from_millis(0);
    (updater, home, src, installed)
}

fn changes_by_path(plan: &Plan) -> std::collections::BTreeMap<&str, &Change> {
    plan.changes.iter().map(|c| (c.path.as_str(), c)).collect()
}

/// The record writer Go swaps out to make one write fail, then another succeed.
static RECORD_CALLS: AtomicUsize = AtomicUsize::new(0);
static RECORD_FAILURES: AtomicUsize = AtomicUsize::new(0);

fn flaky_record(home: &Path, entry: Entry) -> Result<(), skilllock::Error> {
    let call = RECORD_CALLS.fetch_add(1, Ordering::SeqCst) + 1;
    if call <= RECORD_FAILURES.load(Ordering::SeqCst) {
        return Err(skilllock::Error::Io(io::Error::other("disk busy")));
    }
    skilllock::record(home, entry)
}

#[test]
fn a_plan_lists_what_the_update_would_add_change_and_remove() {
    let (u, _home, src, _installed) = install("plan-lists");
    put(src.path(), "SKILL.md", SKILL_V2);
    put(src.path(), "scripts/lint.py", "print('x')\n");
    std::fs::remove_file(src.path().join("scripts").join("run.sh")).expect("remove file");
    let plan = u.plan("mine").expect("plan");
    let got = changes_by_path(&plan);
    assert_eq!(got.len(), 3, "plan = {:?}", plan.changes);
    assert_eq!(got["SKILL.md"].kind, Kind::Changed);
    assert_eq!(got["scripts/lint.py"].kind, Kind::Added);
    assert_eq!(got["scripts/run.sh"].kind, Kind::Removed);
    assert!(!got["SKILL.md"].code, "only Markdown reads as instructions");
    assert!(got["scripts/lint.py"].code);
    assert!(got["scripts/run.sh"].code);
    assert!(got["SKILL.md"].diff.contains("v2"));
    assert!(got["scripts/lint.py"].diff.contains("print('x')"));
    assert!(got["scripts/run.sh"].diff.contains("echo one"));
    assert_eq!(plan.state, "source_changed");
    assert!(!plan.overwrites_local);
    assert!(!plan.plan_id.is_empty());
}

#[test]
fn apply_brings_the_copy_in_line_with_the_source_and_records_it() {
    let (u, home, src, installed) = install("apply-records");
    put(src.path(), "SKILL.md", SKILL_V2);
    put(src.path(), "scripts/lint.py", "print('x')\n");
    std::fs::remove_file(src.path().join("scripts").join("run.sh")).expect("remove file");
    let plan = u.plan("mine").expect("plan");
    u.apply("mine", &plan.plan_id, false).expect("apply");
    assert_eq!(
        skilllock::digest(src.path()).expect("src"),
        skilllock::digest(&installed).expect("inst"),
        "the copy still differs from the source"
    );
    assert!(
        !installed.join("scripts").join("run.sh").exists(),
        "a file the source dropped is still installed"
    );
    let entry = skilllock::find(home.path(), "mine", "global")
        .expect("lock")
        .expect("entry");
    assert_eq!(
        skilllock::assess(&entry, &installed),
        State::Synced,
        "after the update the skill reads {}",
        entry.digest
    );
    let work = home.path().join(".skill-update");
    let leftovers = std::fs::read_dir(&work).map(|d| d.count()).unwrap_or(0);
    assert_eq!(leftovers, 0, "working files were left behind");
    let again = u.plan("mine").expect("re-plan");
    assert!(
        again.changes.is_empty(),
        "a second plan still finds changes"
    );
}

#[test]
fn a_plan_goes_stale_when_any_side_moves_after_it_was_shown() {
    // The source moved again.
    let (u, _home, src, installed) = install("stale-source");
    put(src.path(), "SKILL.md", SKILL_V2);
    let plan = u.plan("mine").expect("plan");
    put(src.path(), "scripts/run.sh", "echo three\n");
    let before = read(&installed, "SKILL.md");
    assert_eq!(u.apply("mine", &plan.plan_id, true), Err(Error::Stale));
    assert_eq!(
        read(&installed, "SKILL.md"),
        before,
        "a stale plan changed the installed copy"
    );

    // The copy was edited.
    let (u, _home, src, installed) = install("stale-copy");
    put(src.path(), "SKILL.md", SKILL_V2);
    let plan = u.plan("mine").expect("plan");
    put(&installed, "SKILL.md", "edited\n");
    let before = read(&installed, "SKILL.md");
    assert_eq!(u.apply("mine", &plan.plan_id, true), Err(Error::Stale));
    assert_eq!(read(&installed, "SKILL.md"), before);

    // The record was swapped to another folder.
    let (u, home, src, installed) = install("stale-record");
    put(src.path(), "SKILL.md", SKILL_V2);
    let plan = u.plan("mine").expect("plan");
    let other = scratch("stale-record-other");
    put(other.path(), "SKILL.md", SKILL_V2);
    put(other.path(), "scripts/run.sh", "echo one\n");
    let mut entry = skilllock::find(home.path(), "mine", "global")
        .expect("lock")
        .expect("entry");
    entry.source = other.path().to_string_lossy().into_owned();
    skilllock::record(home.path(), entry).expect("re-record");
    let before = read(&installed, "SKILL.md");
    assert_eq!(u.apply("mine", &plan.plan_id, true), Err(Error::Stale));
    assert_eq!(read(&installed, "SKILL.md"), before);
}

#[test]
fn overwriting_an_edited_copy_needs_an_explicit_confirmation() {
    let (u, _home, src, installed) = install("confirm");
    put(src.path(), "SKILL.md", SKILL_V2);
    put(&installed, "scripts/run.sh", "echo local edit\n");
    let plan = u.plan("mine").expect("plan");
    assert!(plan.overwrites_local, "plan = {plan:?}");
    assert_eq!(plan.state, "diverged");
    assert_eq!(
        u.apply("mine", &plan.plan_id, false),
        Err(Error::NeedsConfirm)
    );
    assert_eq!(
        read(&installed, "scripts/run.sh"),
        "echo local edit\n",
        "an unconfirmed update overwrote the local edit"
    );
    u.apply("mine", &plan.plan_id, true)
        .expect("confirmed apply");
    assert_eq!(read(&installed, "scripts/run.sh"), "echo one\n");
}

/// A failure while swapping the new copy in leaves the old copy byte for byte as
/// it was, and no working files behind.
#[test]
fn a_failed_swap_leaves_the_old_copy_intact() {
    let (u, home, src, installed) = install("failed-swap");
    put(src.path(), "SKILL.md", SKILL_V2);
    put(src.path(), "scripts/lint.py", "print('x')\n");
    let old_digest = skilllock::digest(&installed).expect("digest");
    let old_skill = read(&installed, "SKILL.md");
    let plan = u.plan("mine").expect("plan");
    static SWAP_CALLS: AtomicUsize = AtomicUsize::new(0);
    fn rename_second_fails(from: &Path, to: &Path) -> io::Result<()> {
        if SWAP_CALLS.fetch_add(1, Ordering::SeqCst) == 1 {
            return Err(io::Error::other("the volume went away"));
        }
        std::fs::rename(from, to)
    }
    SWAP_CALLS.store(0, Ordering::SeqCst);
    let mut u = u;
    u.rename = rename_second_fails;
    let err = u
        .apply("mine", &plan.plan_id, false)
        .expect_err("want ErrFailed");
    assert!(matches!(err, Error::Failed { .. }), "Apply = {err}");
    assert_eq!(skilllock::digest(&installed).expect("digest"), old_digest);
    assert_eq!(read(&installed, "SKILL.md"), old_skill);
    assert!(
        !installed.join("scripts").join("lint.py").exists(),
        "half of the new copy is installed"
    );
    let work = home.path().join(".skill-update");
    let leftovers = std::fs::read_dir(&work).map(|d| d.count()).unwrap_or(0);
    assert_eq!(leftovers, 0, "working files were left behind");
    let entry = skilllock::find(home.path(), "mine", "global")
        .expect("lock")
        .expect("entry");
    assert_eq!(
        skilllock::assess(&entry, &installed),
        State::SourceChanged,
        "the record moved although nothing was installed"
    );
}

#[test]
fn only_a_copy_from_a_local_folder_can_be_updated() {
    let (u, home, _src, _installed) = install("only-copy");
    for (name, want) in [
        ("nope", Error::NotRecorded),
        ("../x", Error::BadName),
        ("a/b", Error::BadName),
        ("", Error::BadName),
        ("mine ", Error::BadName),
    ] {
        assert_eq!(u.plan(name), Err(want), "Plan({name:?})");
    }
    let entry = skilllock::find(home.path(), "mine", "global")
        .expect("lock")
        .expect("entry");
    for (mode, source) in [
        ("link", entry.source.clone()),
        ("copy", "https://example.com/s".to_owned()),
        ("copy", "skills/mine".to_owned()),
    ] {
        let mut mutated = entry.clone();
        mutated.mode = mode.to_owned();
        mutated.source = source;
        skilllock::record(home.path(), mutated).expect("record");
        assert_eq!(u.plan("mine"), Err(Error::NotLocal));
    }
    let mut gone = entry.clone();
    gone.source = scratch("only-copy-gone")
        .path()
        .join("gone")
        .to_string_lossy()
        .into_owned();
    skilllock::record(home.path(), gone).expect("record");
    assert_eq!(u.plan("mine"), Err(Error::SourceMissing));
}

#[test]
fn an_update_never_copies_what_an_install_would_not() {
    let (u, _home, src, installed) = install("never-copies");
    put(src.path(), ".git/HEAD", "ref");
    put(src.path(), "SKILL.md", SKILL_V2);
    let plan = u.plan("mine").expect("plan");
    assert_eq!(
        plan.changes
            .iter()
            .map(|c| c.path.as_str())
            .collect::<Vec<_>>(),
        vec!["SKILL.md"],
        "plan = {:?}",
        plan.changes
    );
    u.apply("mine", &plan.plan_id, false).expect("apply");
    assert!(
        std::fs::symlink_metadata(installed.join(".git")).is_err(),
        ".git was copied into the skill"
    );
}

#[test]
fn a_too_large_skill_is_refused_not_truncated() {
    let (u, _home, src, _installed) = install("too-large");
    for i in 0..=skilllock::MAX_FILES {
        put(src.path(), &format!("bulk/{}", format_args!("{i:04}")), "x");
    }
    assert_eq!(u.plan("mine"), Err(Error::TooLarge));
}

#[test]
fn a_plan_keeps_what_it_shows_bounded() {
    let (u, _home, src, _installed) = install("bounded");
    put(
        src.path(),
        "scripts/big.sh",
        &"line of a long script\n".repeat(4000),
    );
    let plan = u.plan("mine").expect("plan");
    let change = changes_by_path(&plan)["scripts/big.sh"];
    assert!(
        change.truncated,
        "an oversized file must be marked truncated"
    );
    assert!(
        change.diff.is_empty(),
        "and not shown cut: {:?}",
        change.diff
    );
}

#[test]
fn a_plan_id_is_deterministic_and_moves_with_anything_it_describes() {
    let (u, _home, src, installed) = install("plan-id");
    put(src.path(), "SKILL.md", SKILL_V2);
    let first = u.plan("mine").expect("plan").plan_id;
    assert_eq!(
        u.plan("mine").expect("plan").plan_id,
        first,
        "same state, same id"
    );
    put(&installed, "extra.md", "nothing to compare\n");
    let _ = std::fs::remove_file(installed.join("extra.md"));
    assert_eq!(u.plan("mine").expect("plan").plan_id, first);
    put(src.path(), "scripts/lint.py", "print('x')\n");
    assert_ne!(
        u.plan("mine").expect("plan").plan_id,
        first,
        "an added change must move the id"
    );
}

#[test]
fn a_record_write_that_fails_once_is_retried_and_one_that_keeps_failing_is_healed_by_the_next_apply()
 {
    let (u, home, src, installed) = install("record-retry");
    put(src.path(), "SKILL.md", SKILL_V2);
    let plan = u.plan("mine").expect("plan");
    RECORD_CALLS.store(0, Ordering::SeqCst);
    RECORD_FAILURES.store(1, Ordering::SeqCst);
    let mut u = u;
    u.record_entry = flaky_record;
    u.apply("mine", &plan.plan_id, false)
        .expect("a record that fails once");
    let entry = skilllock::find(home.path(), "mine", "global")
        .expect("lock")
        .expect("entry");
    assert_eq!(skilllock::assess(&entry, &installed), State::Synced);

    // The record keeps failing: the copy is still updated, and the failure says
    // so rather than claiming nothing happened.
    put(
        src.path(),
        "SKILL.md",
        "---\nname: mine\ndescription: d\n---\nv3\n",
    );
    let plan = u.plan("mine").expect("plan");
    RECORD_FAILURES.store(usize::MAX, Ordering::SeqCst);
    let err = u
        .apply("mine", &plan.plan_id, false)
        .expect_err("a record that keeps failing");
    assert!(matches!(err, Error::Failed { .. }), "Apply = {err}");
    assert!(
        err.to_string().contains("the copy is updated"),
        "the failure must say the copy moved: {err}"
    );
    assert!(read(&installed, "SKILL.md").contains("v3"));

    // The next apply with a working writer heals the record.
    u.record_entry = skilllock::record;
    let healed = u.plan("mine").expect("plan");
    assert!(
        healed.changes.is_empty(),
        "the copy already matches: {healed:?}"
    );
    u.apply("mine", &healed.plan_id, true)
        .expect("healed apply");
    let entry = skilllock::find(home.path(), "mine", "global")
        .expect("lock")
        .expect("entry");
    assert_eq!(skilllock::assess(&entry, &installed), State::Synced);
}

/// Go's `apply=false` promise, carried to this machine: planning reads and
/// writes nothing at all.
#[test]
fn planning_touches_neither_copy_nor_record() {
    let (u, home, src, installed) = install("plans-nothing");
    put(src.path(), "SKILL.md", SKILL_V2);
    let before_tree = skilllock::digest(&installed).expect("installed digest");
    let before_lock = std::fs::read(skilllock::path(home.path())).expect("lock bytes");
    let plan = u.plan("mine").expect("plan");
    assert!(!plan.changes.is_empty());
    assert_eq!(
        skilllock::digest(&installed).expect("installed digest"),
        before_tree
    );
    assert_eq!(
        std::fs::read(skilllock::path(home.path())).expect("lock bytes"),
        before_lock,
        "a plan wrote the record it never applied"
    );
}
