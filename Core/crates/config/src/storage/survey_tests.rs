//! The survey read half, against a fixture tree (Go `survey_test.go` and
//! `leftbehind_test.go`).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use crate::paths::DirEnv;
use crate::roots::{self, RootEnv, RootId};

use super::survey::{
    Cancel, Counting, Root, SurveyFault, Walker, count_tree, layout, left_behind, survey,
    survey_root, survey_with, volume_key, volume_of,
};

/// The budget Go's stalled-walk tests use: long enough to reach the first entry
/// on a loaded runner, and how long that test waits.
const STALLED_BUDGET: Duration = Duration::from_millis(500);

/// Binds the declared roots inside one fixture directory. Nothing is read from
/// the process environment, so a run whose ambient `REASONIX_RS_*` is set cannot
/// redden these, and no walk escapes into a real user cache.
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

/// Writes `size` bytes, creating the parent directories.
fn write_at(path: &Path, size: usize) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, vec![b'0'; size]).expect("write fixture file");
}

fn find(roots: &[Root], id: RootId) -> Root {
    roots
        .iter()
        .find(|root| root.id == id)
        .unwrap_or_else(|| panic!("root {:?} missing from the survey", id))
        .clone()
}

/// Stands in for a filesystem whose walk reports what it found and then never
/// comes back, the way a huge or network-mounted tree does.
fn stalled_walker(release: Arc<AtomicBool>) -> Walker {
    Arc::new(move |request: &Counting<'_>| {
        let fault = count_tree(request);
        park_until_release(&release);
        fault
    })
}

/// A walk that meets a refusal before the budget spends itself, then stalls.
fn refused_then_stalled_walker(release: Arc<AtomicBool>) -> Walker {
    Arc::new(move |request: &Counting<'_>| {
        request.tally.fail(SurveyFault::Unreachable {
            kind: io::ErrorKind::PermissionDenied,
        });
        park_until_release(&release);
        None
    })
}

fn park_until_release(release: &AtomicBool) {
    while !release.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(5));
    }
}

// The survey reads the root table, so every declared root appears without this
// module being told the set — that is what keeps a newly declared root from
// silently going unaccounted for.
#[test]
fn the_survey_covers_every_declared_root() {
    let dir = tempfile::tempdir().expect("fixture");
    let roots = survey(&fixture(dir.path(), &[]), &Cancel::new());
    let ids = roots::root_ids();
    assert_eq!(
        roots.len(),
        ids.len(),
        "the survey carries {} roots, the table declares {}",
        roots.len(),
        ids.len()
    );
    for id in ids {
        find(&roots, id);
    }
}

// Bytes and files are counted, not estimated: the number is what a user decides
// to delete on. A zero-byte file is the case an estimate gets wrong.
#[test]
fn the_survey_counts_what_is_actually_there() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    write_at(&dir.path().join("sessions").join("a.jsonl"), 1200);
    write_at(&dir.path().join("sessions").join("a.events.jsonl"), 800);
    write_at(&dir.path().join("sessions").join("empty.jsonl"), 0);
    write_at(&dir.path().join("archive").join("old.jsonl"), 4000);

    let state = find(&survey(&binding, &Cancel::new()), RootId::State);
    assert_eq!((state.bytes, state.files), (6000, 4), "state = {state:?}");
    assert!(!state.missing, "a written root is not missing");
    assert!(!state.truncated, "a small root finishes inside the budget");
    assert_eq!(state.fault, None, "a clean walk carries no fault");
}

// A root nothing has written is not a failure. A fresh install has no worktrees,
// and zero is the honest answer rather than an error.
#[test]
fn a_never_written_root_reports_missing_rather_than_failing() {
    let dir = tempfile::tempdir().expect("fixture");
    let unwritten = dir.path().join("never-created");
    let binding = fixture(dir.path(), &[("REASONIX_RS_STATE_HOME", &unwritten)]);

    let state = find(&survey(&binding, &Cancel::new()), RootId::State);
    assert!(
        state.missing,
        "an unwritten root reports missing: {state:?}"
    );
    assert_eq!((state.bytes, state.files), (0, 0));
    assert_eq!(state.fault, None, "an unwritten root is not a failure");
}

// A directory the OS will not open is the other answer, and it is not the
// missing one: the walk reached the path and was refused below it.
#[test]
fn a_root_that_refuses_to_be_walked_is_not_reported_missing() {
    let dir = tempfile::tempdir().expect("fixture");
    let blocker = dir.path().join("not-a-directory");
    write_at(&blocker, 32);
    let binding = fixture(dir.path(), &[("REASONIX_RS_CACHE_HOME", &blocker)]);

    let cache = find(&survey(&binding, &Cancel::new()), RootId::Cache);
    assert!(!cache.missing, "the path is there: {cache:?}");
    assert!(
        matches!(cache.fault, Some(SurveyFault::Unreachable { .. })),
        "a refused walk carries its class, not a sentence: {cache:?}"
    );
    assert!(!cache.truncated);
}

// The survey carries whether a root may be moved and what pins it, so a surface
// offering relocation never has to decide that for itself.
#[test]
fn the_survey_carries_relocation_facts() {
    let dir = tempfile::tempdir().expect("fixture");
    let pinned = dir.path().join("pinned-state");
    let binding = fixture(dir.path(), &[("REASONIX_RS_STATE_HOME", &pinned)]);

    let roots = survey(&binding, &Cancel::new());
    let state = find(&roots, RootId::State);
    assert!(state.relocatable, "the state root may move");
    assert_eq!(state.pinned_by, "REASONIX_RS_STATE_HOME");
    assert_eq!(state.dir, pinned, "the pin is what resolved");
    let locks = find(&roots, RootId::Locks);
    assert!(!locks.relocatable, "the locks root never reports movable");
    assert_eq!(find(&roots, RootId::Home).pinned_by, "REASONIX_RS_HOME");
}

// Free space is what decides whether a move fits, so a surveyed root carries
// the volume under it. Both supported OSes have a leg now.
#[cfg(any(unix, windows))]
#[test]
fn the_survey_reads_the_volume_under_each_root() {
    let dir = tempfile::tempdir().expect("fixture");
    let state = find(
        &survey(&fixture(dir.path(), &[]), &Cancel::new()),
        RootId::State,
    );
    let volume = state.volume.expect("a surveyed root carries its volume");
    assert!(volume.total > 0, "volume = {volume:?}");
    assert!(volume.free > 0, "volume = {volume:?}");
    assert!(
        volume.free <= volume.total,
        "free {} exceeds total {}",
        volume.free,
        volume.total
    );
}

#[cfg(not(any(unix, windows)))]
#[test]
fn the_survey_reports_no_volume_when_the_os_has_no_leg() {
    // An OS with no capacity leg answers that nobody measured its volume, so
    // "unasked" stays distinguishable from a zeroed pair.
    let dir = tempfile::tempdir().expect("fixture");
    let state = find(
        &survey(&fixture(dir.path(), &[]), &Cancel::new()),
        RootId::State,
    );
    assert_eq!(state.volume, None);
}

#[test]
fn volume_of_answers_the_same_shape_as_a_survey() {
    let dir = tempfile::tempdir().expect("fixture");
    let volume = volume_of(dir.path());
    #[cfg(unix)]
    {
        let volume = volume.expect("the fixture's volume answers");
        assert_eq!(volume.path, dir.path());
        assert!(volume.free <= volume.total);
        assert!(volume.total > 0);
    }
    #[cfg(windows)]
    {
        let volume = volume.expect("the fixture's volume answers");
        assert_ne!(
            volume.path,
            dir.path(),
            "Windows answers with the volume name"
        );
        assert!(
            dir.path().starts_with(&volume.path),
            "volume name {} is not a prefix of the asked path",
            volume.path.display()
        );
        assert!(volume.free <= volume.total);
        assert!(volume.total > 0);
    }
    #[cfg(not(any(unix, windows)))]
    assert_eq!(volume, None, "no volume is an answer, a zero is not");
}

// A cancelled survey stops where it is and says so, rather than running a walk
// nobody is waiting for any more.
#[test]
fn a_cancelled_survey_says_why_it_stopped() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    write_at(&dir.path().join("sessions").join("a.jsonl"), 10);

    let cancel = Cancel::new();
    cancel.cancel();
    let state = find(&survey(&binding, &cancel), RootId::State);
    assert_eq!(state.fault, Some(SurveyFault::Cancelled));
    assert_eq!((state.bytes, state.files), (0, 0), "no walk ran");
}

// One root answers on its own; a caller that cancels mid-survey still gets the
// rows that finished.
#[test]
fn survey_root_measures_one_root_and_refuses_an_undeclared_id() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    write_at(&dir.path().join("sessions").join("a.jsonl"), 10);

    let state = survey_root(&binding, "state", &Cancel::new()).expect("state is declared");
    assert_eq!((state.bytes, state.files), (10, 1), "state = {state:?}");
    assert!(!state.truncated, "one small root is not a stalled walk");
    assert_eq!(survey_root(&binding, "nope", &Cancel::new()), None);
    assert_eq!(survey_root(&binding, "", &Cancel::new()), None);
}

// A walk that never comes back costs one row's precision, not the panel: the
// counts taken so far survive and the row says it is a lower bound.
#[test]
fn the_survey_returns_partial_count_when_a_walk_stalls() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    write_at(&dir.path().join("sessions").join("a.jsonl"), 1200);

    let release = Arc::new(AtomicBool::new(false));
    let roots = survey_with(
        &binding,
        &Cancel::new(),
        STALLED_BUDGET,
        &stalled_walker(Arc::clone(&release)),
    );
    release.store(true, Ordering::Relaxed);

    let state = find(&roots, RootId::State);
    assert!(
        state.truncated,
        "a stalled walk reports truncated: {state:?}"
    );
    assert_eq!(
        (state.bytes, state.files),
        (1200, 1),
        "the partial count survives"
    );
    assert_eq!(
        state.fault, None,
        "a spent budget is truncated, not an error"
    );
    assert!(!state.missing, "a truncated root is not an unwritten one");
    assert!(
        find(&roots, RootId::Cache).missing,
        "one parked walk does not decide the other rows"
    );
}

// Both halves of a degraded row survive together: a refusal found before the
// budget ran out is still why the caller stopped.
#[test]
fn a_truncated_root_keeps_the_error_found_before_the_budget_ran_out() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    write_at(&dir.path().join("sessions").join("a"), 5);

    let release = Arc::new(AtomicBool::new(false));
    let roots = survey_with(
        &binding,
        &Cancel::new(),
        STALLED_BUDGET,
        &refused_then_stalled_walker(Arc::clone(&release)),
    );
    release.store(true, Ordering::Relaxed);

    let state = find(&roots, RootId::State);
    assert!(state.truncated, "the spent budget is reported: {state:?}");
    assert_eq!(
        state.fault,
        Some(SurveyFault::Unreachable {
            kind: io::ErrorKind::PermissionDenied
        }),
        "the refusal found first is kept"
    );
}

// Layout resolves every root without reading one: rows a caller can draw now,
// filled in later. It takes no walk at all, which is the structural form of the
// guarantee Go's stalled-walk test proves by standing one in.
#[test]
fn layout_resolves_every_root_and_reads_nothing() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    write_at(&dir.path().join("sessions").join("a.jsonl"), 10);

    let roots = layout(&binding);
    assert_eq!(roots.len(), roots::root_ids().len());
    for root in &roots {
        assert!(
            root.pending,
            "{:?} was resolved but not marked: {root:?}",
            root.id
        );
        assert_eq!((root.bytes, root.files), (0, 0), "{:?} was walked", root.id);
        assert!(
            !root.dir.as_os_str().is_empty(),
            "{:?} resolved to nothing",
            root.id
        );
        assert!(!root.missing, "layout never claims a root is unwritten");
        assert!(!root.truncated, "layout never ran a budget");
        assert_eq!(root.fault, None);
    }
}

// The other half of `layout`'s guard, as in Go's `Layout` (`survey.go:79`): an
// unresolved root is described without a marker, because it has no measurement to
// wait for and the panel polls only the rows the marker names.
#[test]
fn layout_marks_nothing_for_a_root_that_resolves_no_directory() {
    let dir = tempfile::tempdir().expect("fixture");
    // No home and no cache variable, so every declared root resolves to nothing.
    let binding = RootEnv {
        env: DirEnv::with_vars(BTreeMap::new(), dir.path().to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    };

    let roots = layout(&binding);
    assert_eq!(roots.len(), roots::root_ids().len());
    for root in &roots {
        assert!(
            root.dir.as_os_str().is_empty(),
            "{:?} resolved on a binding that names nothing: {root:?}",
            root.id
        );
        assert!(
            !root.pending,
            "{:?} was promised a measurement it cannot make",
            root.id
        );
        assert_eq!((root.bytes, root.files), (0, 0), "{:?} was walked", root.id);
        assert!(!root.missing, "layout never claims a root is unwritten");
        assert_eq!(root.volume, None, "{:?} probed an unnamed path", root.id);
    }
}

// State falls back to home, so on a default install they are one folder. Home
// declares no entries of its own, and it must not be credited with the sessions
// and archive state declares in that same folder.
#[test]
fn a_root_sharing_its_directory_is_not_credited_with_the_neighbours_entries() {
    let dir = tempfile::tempdir().expect("fixture");
    let binding = fixture(dir.path(), &[]);
    write_at(&dir.path().join("sessions").join("a.jsonl"), 4000);
    write_at(&dir.path().join("archive").join("old.jsonl"), 2000);
    write_at(&dir.path().join(".env"), 100);
    write_at(&dir.path().join("browser").join("profile.bin"), 500);

    let roots = survey(&binding, &Cancel::new());
    let state = find(&roots, RootId::State);
    assert_eq!((state.bytes, state.files), (6000, 2), "state = {state:?}");
    let home = find(&roots, RootId::Home);
    assert_eq!(
        (home.bytes, home.files),
        (600, 2),
        "home counted what state owns: {home:?}"
    );
}

#[test]
fn the_volume_key_groups_roots_that_share_one_filesystem() {
    #[cfg(windows)]
    {
        assert_eq!(volume_key(Path::new("C:\\Users\\u\\.reasonix")), "c:");
        assert_eq!(volume_key(Path::new("D:/moved/state")), "d:");
        assert_eq!(volume_key(Path::new("relative\\spellings")), "/");
    }
    #[cfg(not(windows))]
    {
        assert_eq!(volume_key(Path::new("/home/u/.reasonix")), "/");
        assert_eq!(volume_key(Path::new("relative/spellings")), "/");
    }
}

// Two roots in two folders under one parent, pinned the way a relocation leaves
/// them: what the panel has to say about the old one.
fn split_roots(base: &Path) -> (PathBuf, PathBuf) {
    let home = base.join("home");
    let state = base.join("state");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&state).expect("create state");
    (home, state)
}

fn split_binding(home: &Path, state: &Path) -> RootEnv {
    fixture(home, &[("REASONIX_RS_STATE_HOME", state)])
}

// A single file left behind is reported, not only directories: the remembered
// project list is one.
#[test]
fn left_behind_names_a_single_file() {
    let dir = tempfile::tempdir().expect("fixture");
    let (home, state) = split_roots(dir.path());
    write_at(&home.join("serve-workspaces.json"), 1);

    let left = left_behind(&split_binding(&home, &state)).expect("one entry is left");
    assert_eq!(left.dir, home);
    assert_eq!(left.names, vec!["serve-workspaces.json".to_owned()]);
}

// Everything still sitting in the old root is reported, including a plain file
// both roots have: the new one wins, and the user is told the old one is there.
#[test]
fn left_behind_lists_conflicts_and_mergeable_entries() {
    let dir = tempfile::tempdir().expect("fixture");
    let (home, state) = split_roots(dir.path());
    write_at(&home.join("serve-workspaces.json"), 1);
    write_at(&state.join("serve-workspaces.json"), 1);
    write_at(&home.join("memory").join("global").join("a.md"), 1);
    write_at(&state.join("memory").join("global").join("b.md"), 1);
    write_at(&home.join("AGENTS.md"), 1);
    write_at(&state.join("AGENTS.md"), 1);

    let mut names = left_behind(&split_binding(&home, &state))
        .expect("entries are left")
        .names;
    names.sort();
    assert_eq!(
        names,
        vec![
            "AGENTS.md".to_owned(),
            "memory".to_owned(),
            "serve-workspaces.json".to_owned()
        ]
    );
}

// A link left in the old root is reported too: adoption does not touch it.
#[cfg(unix)]
#[test]
fn left_behind_lists_a_link() {
    let dir = tempfile::tempdir().expect("fixture");
    let (home, state) = split_roots(dir.path());
    let target = dir.path().join("dotfiles-memory");
    write_at(&target.join("global").join("m.md"), 1);
    std::os::unix::fs::symlink(&target, home.join("memory")).expect("symlink");

    let left = left_behind(&split_binding(&home, &state)).expect("the link is left");
    assert_eq!(left.names, vec!["memory".to_owned()]);
}

#[test]
fn left_behind_is_empty_when_nothing_is_there() {
    let dir = tempfile::tempdir().expect("fixture");
    let (home, state) = split_roots(dir.path());
    assert_eq!(left_behind(&split_binding(&home, &state)), None);
}

// One folder under two names is no relocation, and a run that resolved nothing has
// nothing to report.
#[test]
fn left_behind_is_empty_when_the_roots_are_one_folder() {
    let dir = tempfile::tempdir().expect("fixture");
    write_at(&dir.path().join("memory").join("global").join("a.md"), 1);
    assert_eq!(
        left_behind(&fixture(dir.path(), &[])),
        None,
        "state falls back to home"
    );

    let unresolved = RootEnv {
        env: DirEnv::with_vars(BTreeMap::new(), dir.path().to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    };
    assert_eq!(left_behind(&unresolved), None);
}
