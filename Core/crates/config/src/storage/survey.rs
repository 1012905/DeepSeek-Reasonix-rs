//! What the runtime keeps on disk: how much each declared root holds, and what
//! the volume under it has left (Go `internal/state/storage/survey.go`).
//!
//! The store reads the root table rather than a list of its own, so a root
//! declared in `roots.rs` is accounted for here without this module being told
//! about it. Sizes are what the walk actually counted, never estimates: a
//! surface that offers to delete things decides on the number.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use reasonix_platform::volume::{self, Volume};

use crate::paths::clean_path;
use crate::roots::{self, RootEnv, RootId};

/// How long one root may be walked. A root that exceeds it reports what was
/// counted with `truncated` set, so a huge or stalled directory costs the user
/// one row's precision rather than the whole panel.
pub const BUDGET: Duration = Duration::from_secs(10);

/// Whether the caller is still waiting. Go threads this as a context; this
/// crate may not reach the agent's token, so a survey takes the flag itself.
#[derive(Debug, Default, Clone)]
pub struct Cancel(Arc<std::sync::atomic::AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Tells every survey sharing this flag to stop where it is.
    pub fn cancel(&self) {
        use std::sync::atomic::Ordering;
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.0.load(Ordering::Relaxed)
    }
}

/// Why a walk stopped short of measuring everything. The class is the answer,
/// never a sentence: a spent budget and a refused directory are two different
/// things to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SurveyFault {
    /// A filesystem call refused; the counts describe only what was reachable.
    Unreachable { kind: io::ErrorKind },
    /// The caller stopped waiting before the walk finished.
    Cancelled,
}

/// One root as measured: where it resolved to, whether a user may move it, and
/// what it costs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub id: RootId,
    pub dir: PathBuf,
    pub relocatable: bool,
    /// The variable holding this root in place, "" when none does. A root that
    /// is pinned cannot be moved from the application.
    pub pinned_by: &'static str,
    pub bytes: i64,
    pub files: i64,
    /// A root nothing has written. Not an error: a fresh install has no
    /// worktrees, and zero is the honest answer.
    pub missing: bool,
    /// A walk that hit `BUDGET` before finishing, so the counts are a lower
    /// bound rather than the total.
    pub truncated: bool,
    /// A root `layout` described that nobody has measured yet.
    pub pending: bool,
    pub fault: Option<SurveyFault>,
    /// The filesystem `dir` sits on. Roots sharing a volume report the same
    /// one, which is what lets a reader see that moving one buys nothing.
    pub volume: Option<Volume>,
}

/// What a move made by an earlier version left in the previous root, and where
/// it still is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftBehind {
    pub dir: PathBuf,
    pub names: Vec<String>,
}

/// One directory a walk has been asked to count.
pub(super) struct Counting<'a> {
    pub(super) dir: &'a Path,
    pub(super) skip: &'a [String],
    pub(super) tally: &'a Tally,
    pub(super) stop: &'a Stop,
}

/// The directory walk, held behind a seam so a test can stand a stalled
/// filesystem in the place of one that answers. A walk reads the request once.
pub(super) type Walker = Arc<dyn Fn(&Counting<'_>) -> Option<SurveyFault> + Send + Sync + 'static>;

/// When a walk must give up: the caller stopped waiting, or the budget ran out.
#[derive(Clone)]
pub(super) struct Stop {
    cancel: Cancel,
    deadline: Option<Instant>,
}

impl Stop {
    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    fn expired(&self) -> bool {
        self.deadline.is_some_and(|at| Instant::now() >= at)
    }
}

/// The running count of one walk. It is read by whoever gave up waiting while
/// the walk may still be inside a call that cannot be interrupted.
#[derive(Default)]
pub(super) struct Tally {
    bytes: std::sync::atomic::AtomicI64,
    files: std::sync::atomic::AtomicI64,
    fault: Mutex<Option<SurveyFault>>,
}

impl Tally {
    /// Keeps the first refusal. A later one tells the caller nothing the first
    /// did not.
    pub(super) fn fail(&self, fault: SurveyFault) {
        let mut held = self
            .fault
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if held.is_none() {
            *held = Some(fault);
        }
    }

    fn fault(&self) -> Option<SurveyFault> {
        self.fault
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn count(&self, size: i64) {
        use std::sync::atomic::Ordering;
        self.files.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(size, Ordering::Relaxed);
    }
}

/// Resolves every declared root without walking it: where each lives,
/// whether it may move, and what volume it sits on. Sizes stay at zero with
/// `pending` set, so a caller can draw the rows now and fill them in as each
/// root is measured. A root that resolves no directory carries no marker: there
/// is no measurement to wait for, and the panel's poll is driven by the marker.
pub fn layout(binding: &RootEnv) -> Vec<Root> {
    let ids = roots::root_ids();
    let mut cache: BTreeMap<String, Option<Volume>> = BTreeMap::new();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let mut root = describe(binding, id);
        if !root.dir.as_os_str().is_empty() {
            root.volume = volume_for(&mut cache, &root.dir);
            root.pending = true;
        }
        out.push(root);
    }
    out
}

/// Measures every declared root, each within `BUDGET`. It never fails as a
/// whole: a root that cannot be read carries its own fault, because one
/// unreadable directory must not deny the user the numbers for the rest.
pub fn survey(binding: &RootEnv, cancel: &Cancel) -> Vec<Root> {
    survey_with(binding, cancel, BUDGET, &real_walker())
}

/// Measures one root, so a slow root never holds back the others. `None` when
/// `id` names no declared root. The id is a string because that is what a
/// storage panel passes in, as it is for `Config::set_storage_dir`.
pub fn survey_root(binding: &RootEnv, id: &str, cancel: &Cancel) -> Option<Root> {
    Some(survey_root_with(
        binding,
        RootId::parse(id)?,
        cancel,
        BUDGET,
        &real_walker(),
    ))
}

/// What the volume holding `dir` has left, for a caller that wants one answer
/// rather than a survey. `None` when the OS gives no answer at all.
pub fn volume_of(dir: &Path) -> Option<Volume> {
    volume::read(dir)
}

pub(super) fn survey_with(
    binding: &RootEnv,
    cancel: &Cancel,
    budget: Duration,
    walk: &Walker,
) -> Vec<Root> {
    let ids = roots::root_ids();
    let mut cache: BTreeMap<String, Option<Volume>> = BTreeMap::new();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let mut root = measured(binding, cancel, budget, walk, describe(binding, id));
        if !root.dir.as_os_str().is_empty() {
            root.volume = volume_for(&mut cache, &root.dir);
        }
        out.push(root);
    }
    out
}

pub(super) fn survey_root_with(
    binding: &RootEnv,
    id: RootId,
    cancel: &Cancel,
    budget: Duration,
    walk: &Walker,
) -> Root {
    let mut root = measured(binding, cancel, budget, walk, describe(binding, id));
    if !root.dir.as_os_str().is_empty() {
        root.volume = volume::read(&root.dir);
    }
    root
}

fn describe(binding: &RootEnv, id: RootId) -> Root {
    Root {
        id,
        dir: binding.dir(id),
        relocatable: roots::root_relocatable(id),
        pinned_by: binding.pinned_by(id),
        bytes: 0,
        files: 0,
        missing: false,
        truncated: false,
        pending: false,
        fault: None,
        volume: None,
    }
}

fn volume_for(cache: &mut BTreeMap<String, Option<Volume>>, dir: &Path) -> Option<Volume> {
    let key = volume_key(dir);
    if let Some(read) = cache.get(&key) {
        return read.clone();
    }
    let read = volume::read(dir);
    cache.insert(key, read.clone());
    read
}

/// Groups roots that sit on one filesystem, so the capacity probe runs once per
/// disk rather than once per root.
pub(super) fn volume_key(dir: &Path) -> String {
    match dir.components().next() {
        Some(Component::Prefix(prefix)) => prefix.as_os_str().to_string_lossy().to_lowercase(),
        _ => "/".to_owned(),
    }
}

fn measured(
    binding: &RootEnv,
    cancel: &Cancel,
    budget: Duration,
    walk: &Walker,
    mut root: Root,
) -> Root {
    if root.dir.as_os_str().is_empty() {
        root.missing = true;
        return root;
    }
    let count = measure_root(binding, root.id, &root.dir, budget, cancel, walk);
    root.bytes = count.bytes;
    root.files = count.files;
    root.missing = count.missing;
    root.truncated = count.truncated;
    root.fault = count.fault;
    root
}

/// What one root's walk settled on.
pub(super) struct Measurement {
    pub(super) bytes: i64,
    pub(super) files: i64,
    pub(super) missing: bool,
    pub(super) truncated: bool,
    pub(super) fault: Option<SurveyFault>,
}

/// Sizes what a root owns within `budget` (zero: unlimited, which a move plan
/// needs). The walk runs off to the side so a filesystem call that never returns
/// still lets the caller answer with what was counted.
pub(super) fn measure_root(
    binding: &RootEnv,
    id: RootId,
    dir: &Path,
    budget: Duration,
    cancel: &Cancel,
    walk: &Walker,
) -> Measurement {
    let owned = roots::root_owns(id);
    let skip = match owned.is_empty() {
        true => neighbour_entries(binding, id, dir),
        false => Vec::new(),
    };
    let tally = Arc::new(Tally::default());
    let stop = Stop {
        cancel: cancel.clone(),
        deadline: match budget.is_zero() {
            true => None,
            false => Some(Instant::now() + budget),
        },
    };
    let (settled, arrived) = channel();
    let counted = Arc::clone(&tally);
    let counted_walk = Arc::clone(walk);
    let counted_stop = stop.clone();
    let counted_dir = dir.to_path_buf();
    let counted_owned = owned.clone();
    let counted_skip = skip.clone();
    let _walking = thread::spawn(move || {
        let missing = measure_owned(
            Counting {
                dir: &counted_dir,
                skip: &counted_skip,
                tally: &counted,
                stop: &counted_stop,
            },
            &counted_owned,
            &counted_walk,
        );
        let _ = settled.send(missing);
    });
    let finished = match budget.is_zero() {
        true => arrived.recv().ok(),
        false => arrived.recv_timeout(budget).ok(),
    };
    report(&tally, finished, cancel)
}

/// Reads a walk's partial count out after the caller stopped waiting for it.
fn report(tally: &Tally, finished: Option<bool>, cancel: &Cancel) -> Measurement {
    use std::sync::atomic::Ordering;
    let mut missing = finished.unwrap_or(false);
    let mut truncated = false;
    let mut fault = tally.fault();
    if cancel.is_cancelled() {
        if fault.is_none() {
            fault = Some(SurveyFault::Cancelled);
        }
    } else if finished.is_none() {
        truncated = true;
    }
    if truncated {
        missing = false;
    }
    Measurement {
        bytes: tally.bytes.load(Ordering::Relaxed),
        files: tally.files.load(Ordering::Relaxed),
        missing,
        truncated,
        fault,
    }
}

/// A root sharing its directory with another counts only its declared entries,
/// or the report would credit state with the configuration sitting beside it.
fn measure_owned(request: Counting<'_>, owned: &[String], walk: &Walker) -> bool {
    if owned.is_empty() {
        return measure(&request, walk);
    }
    let mut missing = true;
    for name in owned {
        let entry = request.dir.join(name);
        let child = Counting {
            dir: &entry,
            skip: &[],
            tally: request.tally,
            stop: request.stop,
        };
        if !measure(&child, walk) {
            missing = false;
        }
    }
    missing
}

/// The top-level names another root declares in `dir`. A root that declares
/// nothing is sole occupant only when no other root lives in the same folder;
/// otherwise it is credited with the rest, never with what a neighbour owns.
fn neighbour_entries(binding: &RootEnv, id: RootId, dir: &Path) -> Vec<String> {
    let mut skip: Vec<String> = Vec::new();
    if !is_dir_at(dir) {
        return skip;
    }
    for other in roots::root_ids() {
        if other == id {
            continue;
        }
        let names = roots::root_owns(other);
        if names.is_empty() || !roots::same_path(&binding.dir(other), dir) {
            continue;
        }
        skip.extend(names);
    }
    skip
}

/// Measures one directory into the tally, answering whether nothing is there.
fn measure(request: &Counting<'_>, walk: &Walker) -> bool {
    // Asked before the walk rather than inferred from it: a root nothing has
    // written yet and a root that refused to be read are different answers, and
    // the walk reports both as its first failure.
    if let Err(error) = fs::metadata(request.dir) {
        if error.kind() == io::ErrorKind::NotFound {
            return true;
        }
        request
            .tally
            .fail(SurveyFault::Unreachable { kind: error.kind() });
        return false;
    }
    if let Some(fault) = walk(request) {
        request.tally.fail(fault);
    }
    false
}

/// Counts every file the tree under `dir` holds, reaching what it can and
/// recording the first refusal rather than aborting: an unreadable subtree is a
/// smaller number plus a reason, which is more use than no number at all.
pub(super) fn count_tree(request: &Counting<'_>) -> Option<SurveyFault> {
    if request.stop.cancelled() {
        return Some(SurveyFault::Cancelled);
    }
    if request.stop.expired() {
        return None;
    }
    let entries = match fs::read_dir(request.dir) {
        Ok(entries) => entries,
        Err(error) => return Some(SurveyFault::Unreachable { kind: error.kind() }),
    };
    for entry in entries {
        if request.stop.cancelled() {
            return Some(SurveyFault::Cancelled);
        }
        if request.stop.expired() {
            return None;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                request
                    .tally
                    .fail(SurveyFault::Unreachable { kind: error.kind() });
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if request.skip.iter().any(|skipped| skipped == &name) {
            continue;
        }
        // The stream's own type, not an added stat: a link to a directory is a
        // link, so the walk follows the tree rather than wherever a link points
        // — the same reading Go's `os.DirEntry.IsDir` gives.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            let child_path = entry.path();
            let child = Counting {
                dir: &child_path,
                skip: &[],
                tally: request.tally,
                stop: request.stop,
            };
            if let Some(fault) = count_tree(&child) {
                return Some(fault);
            }
            continue;
        }
        match entry.metadata() {
            Ok(meta) => request
                .tally
                .count(i64::try_from(meta.len()).unwrap_or(i64::MAX)),
            Err(error) => request
                .tally
                .fail(SurveyFault::Unreachable { kind: error.kind() }),
        }
    }
    None
}

pub(super) fn real_walker() -> Walker {
    Arc::new(count_tree)
}

/// Whether `path` is a directory that can be looked at.
pub(crate) fn is_dir_at(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Names the entries an earlier relocation left in the previous root, and where
/// they still are. Boot brings them across on an ordinary install; a run whose
/// roots are redirected by environment refuses that, on the rule that such a run
/// asked for its own copies — so the panel says where they went rather than
/// leaving a wallpaper and a set of rollback backups quietly gone.
///
/// Reporting only. Bringing the entries across is `reasonix-state`'s
/// `adopt_relocated_state_entries`, which this crate may not reach.
pub fn left_behind(binding: &RootEnv) -> Option<LeftBehind> {
    let home = binding.dir(RootId::Home);
    let state = binding.dir(RootId::State);
    if home.as_os_str().is_empty()
        || state.as_os_str().is_empty()
        || same_dir_ignoring_case(&home, &state)
    {
        return None;
    }
    let names: Vec<String> = roots::state_root_entries_early_moves_left()
        .into_iter()
        .filter(|name| home.join(name).symlink_metadata().is_ok())
        .collect();
    (!names.is_empty()).then_some(LeftBehind { dir: home, names })
}

/// `strings.EqualFold` over the cleaned paths: a case-only difference is one
/// folder on the platforms that spell directories that way.
pub(super) fn same_dir_ignoring_case(a: &Path, b: &Path) -> bool {
    let folded = |path: &Path| clean_path(path).to_string_lossy().to_lowercase();
    folded(a) == folded(b)
}
