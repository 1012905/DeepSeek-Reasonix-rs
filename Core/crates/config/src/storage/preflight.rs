//! What has to be true before a root moves (Go `internal/state/storage/preflight.go`).
//!
//! A plan writes nothing, and it collects every refusal it can see: someone
//! picking a drive wants "too small" and "not writable" in one answer, not one
//! per attempt. The dotted code is the identity a caller branches on; the
//! detail is the sentence a person reads, and both travel together.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reasonix_core::fileutil;
use reasonix_platform::volume;

use crate::paths::clean_path;
use crate::roots::{RootEnv, RootId, root_owns, root_relocatable};

use super::marker::{MARKER_NAME, foreign_entries, holds_root};
use super::move_journal::pending_move;
use super::survey::{Cancel, measure_root, real_walker, same_dir_ignoring_case};

/// The slack a move leaves on the target beyond the bytes it copies (Go's
/// `headroom`, `preflight.go:55`): a destination filled to the last byte leaves
/// a machine that cannot write the transcript it was moved to protect.
pub const HEADROOM: i64 = 256 << 20;

/// One reason a move cannot proceed, as the stable wire code the reference
/// emits. Each variant names the `preflight.go` line that produces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalCode {
    /// `preflight.go:66`
    RootImmovable,
    /// `preflight.go:73`
    RootPinned,
    /// `preflight.go:81`
    SourceUnresolved,
    /// `preflight.go:87`
    TargetEmpty,
    /// `preflight.go:93`
    TargetSame,
    /// `preflight.go:100`
    TargetInsideSource,
    /// `preflight.go:106`
    SourceInsideTarget,
    /// `preflight.go:118`
    TargetUnwritable,
    /// `preflight.go:132`
    TargetNotEmpty,
    /// `preflight.go:139`
    TargetTooSmall,
}

impl RefusalCode {
    /// The dotted spelling, as `preflight.go` writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            RefusalCode::RootImmovable => "root.immovable",
            RefusalCode::RootPinned => "root.pinned",
            RefusalCode::SourceUnresolved => "source.unresolved",
            RefusalCode::TargetEmpty => "target.empty",
            RefusalCode::TargetSame => "target.same",
            RefusalCode::TargetInsideSource => "target.inside_source",
            RefusalCode::SourceInsideTarget => "source.inside_target",
            RefusalCode::TargetUnwritable => "target.unwritable",
            RefusalCode::TargetNotEmpty => "target.not_empty",
            RefusalCode::TargetTooSmall => "target.too_small",
        }
    }
}

/// A code and the sentence that goes with it, so a surface never reconstructs
/// the explanation from the code (`Refusal`, `preflight.go:20-23`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: RefusalCode,
    pub detail: String,
}

/// What a move would do, decided before anything is written (`Plan`,
/// `preflight.go:28-47`). A plan with refusals is the answer, not a failure to
/// compute one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub root: RootId,
    pub from: PathBuf,
    pub to: PathBuf,
    pub bytes: i64,
    pub files: i64,
    /// The units `too_small` is decided on, so a surface can show the shortfall
    /// without recomputing it.
    pub need: i64,
    pub free: i64,
    /// The target already holds this root's own data, so the move is the
    /// pointer alone and `bytes` describes what is adopted, not what is copied.
    pub adopt: bool,
    /// What an adopt leaves at the current location (`preflight.go:44-45`).
    pub stays: i64,
    pub refusals: Vec<Refusal>,
}

impl Plan {
    /// Whether the plan may be committed (`Plan.OK`, `preflight.go:50`).
    pub fn ok(&self) -> bool {
        self.refusals.is_empty()
    }
}

/// Decides whether `root` may move to `target` and what it would cost. It
/// writes nothing (`PlanMove`, `preflight.go:61`).
pub fn plan_move(binding: &RootEnv, root: RootId, target: &str, cancel: &Cancel) -> Plan {
    plan_move_sized(binding, root, target, cancel, &disk_free)
}

/// The volume's free bytes, 0 when the OS answers nothing at all — and 0 reads
/// as unknown, never as full (`preflight.go:137`).
pub fn disk_free(dir: &Path) -> i64 {
    volume::read(dir).map_or(0, |read| read.free)
}

/// `plan_move` with the capacity probe behind a seam, the way `survey` stands a
/// walker in for the filesystem: the refusal shapes are then decided without
/// reading live disk numbers.
pub fn plan_move_sized(
    binding: &RootEnv,
    root: RootId,
    target: &str,
    cancel: &Cancel,
    read_free: &dyn Fn(&Path) -> i64,
) -> Plan {
    let trimmed = target.trim();
    let mut plan = Plan {
        root,
        from: PathBuf::new(),
        to: PathBuf::from(trimmed),
        bytes: 0,
        files: 0,
        need: 0,
        free: 0,
        adopt: false,
        stays: 0,
        refusals: Vec::new(),
    };
    if !root_relocatable(root) {
        refuse(
            &mut plan,
            RefusalCode::RootImmovable,
            format!(
                "{} has to stay where every instance can find it",
                root.as_str()
            ),
        );
        return plan;
    }
    let pin = binding.pinned_by(root);
    if !pin.is_empty() {
        refuse(
            &mut plan,
            RefusalCode::RootPinned,
            format!("{pin} is set in the environment; unset it to choose a location here"),
        );
        return plan;
    }
    plan.from = binding.dir(root);
    if plan.from.as_os_str().is_empty() {
        refuse(
            &mut plan,
            RefusalCode::SourceUnresolved,
            "this machine has no resolvable location for that data".to_owned(),
        );
        return plan;
    }
    if plan.to.as_os_str().is_empty() {
        refuse(
            &mut plan,
            RefusalCode::TargetEmpty,
            "choose a folder to move it to".to_owned(),
        );
        return plan;
    }
    plan.to = clean_path(&plan.to);
    if same_dir_ignoring_case(&plan.from, &plan.to) {
        refuse(
            &mut plan,
            RefusalCode::TargetSame,
            "that is where it already is".to_owned(),
        );
        return plan;
    }
    // A target inside the source would have the copy walking into its own
    // output; a source inside the target would delete the destination when the
    // move reclaims it. Both refusals collect: neither early-returns.
    if within(&plan.to, &plan.from) {
        refuse(
            &mut plan,
            RefusalCode::TargetInsideSource,
            "that folder is inside the one being moved".to_owned(),
        );
    }
    if within(&plan.from, &plan.to) {
        refuse(
            &mut plan,
            RefusalCode::SourceInsideTarget,
            "the folder being moved is inside that one".to_owned(),
        );
    }

    let count = measure_root(
        binding,
        root,
        &plan.from,
        Duration::ZERO,
        cancel,
        &real_walker(),
    );
    plan.bytes = count.bytes;
    plan.files = count.files;
    plan.need = count.bytes + HEADROOM;

    let probed = match probe_writable(&plan.to) {
        Ok(existing) => existing,
        Err(reason) => {
            refuse(
                &mut plan,
                RefusalCode::TargetUnwritable,
                format!("that folder cannot be written to: {reason}"),
            );
            return plan;
        }
    };
    if let Ok(names) = entry_names(&plan.to)
        && occupied(&names)
        && !resumes(binding, &plan)
    {
        if holds_root(root, &plan.to, &names) {
            plan.adopt = true;
            plan.stays = plan.bytes;
            let there = measure_root(
                binding,
                root,
                &plan.to,
                Duration::ZERO,
                cancel,
                &real_walker(),
            );
            plan.bytes = there.bytes;
            plan.files = there.files;
            plan.need = HEADROOM;
        } else {
            refuse(
                &mut plan,
                RefusalCode::TargetNotEmpty,
                not_empty_detail(root, &names),
            );
        }
    }
    plan.free = read_free(&probed);
    if plan.free > 0 && plan.free < plan.need {
        let detail = format!(
            "that drive has {} free; the move needs {}",
            human_bytes(plan.free),
            human_bytes(plan.need)
        );
        refuse(&mut plan, RefusalCode::TargetTooSmall, detail);
    }
    plan
}

fn refuse(plan: &mut Plan, code: RefusalCode, detail: String) {
    plan.refusals.push(Refusal { code, detail });
}

/// Whether an unfinished move already claimed this exact destination for this
/// exact root (`resumes`, `preflight.go:161-164`).
fn resumes(binding: &RootEnv, plan: &Plan) -> bool {
    pending_move(binding).is_some_and(|pending| {
        pending.root == plan.root && same_dir_ignoring_case(&pending.to, &plan.to)
    })
}

/// A folder with something in it besides a marker (`occupied`,
/// `preflight.go:150-157`).
fn occupied(names: &[String]) -> bool {
    names.iter().any(|name| name != MARKER_NAME)
}

/// Why the target is refused as a write destination (`probeWritable`,
/// `preflight.go:166-182`), answering the nearest folder that exists so a path
/// still being typed plans as well as one already created.
fn probe_writable(dir: &Path) -> Result<PathBuf, String> {
    let existing = existing_ancestor(dir)?;
    let (probe, path) = fileutil::create_temp_file(&existing, ".reasonix-write-probe-", "")
        .map_err(|error| format!("{}: {error}", existing.display()))?;
    drop(probe);
    fileutil::remove(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(existing)
}

fn existing_ancestor(dir: &Path) -> Result<PathBuf, String> {
    let mut at = clean_path(dir);
    loop {
        match fs::metadata(&at) {
            Ok(found) if found.is_dir() => return Ok(at),
            Ok(_) => return Err(format!("{} is a file, not a folder", at.display())),
            // unix answers a path under a regular file with ENOTDIR, where
            // Windows folds the same fact into NotFound and the walk below
            // reaches the file; both must name the blocking component.
            Err(error) if error.kind() == io::ErrorKind::NotADirectory => {
                let reason = match blocker(&at) {
                    Some(file) => format!("{} is a file, not a folder", file.display()),
                    None => format!("{}: {error}", at.display()),
                };
                return Err(reason);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", at.display())),
        }
        match at.parent() {
            Some(parent) if parent != at => at = parent.to_path_buf(),
            _ => return Err(format!("{}: {}", at.display(), io::ErrorKind::NotFound)),
        }
    }
}

/// The component of `path` that is a regular file rather than a folder, which
/// is what stops the path being probed; `None` when the tree moved under the
/// stat that reported it.
fn blocker(path: &Path) -> Option<PathBuf> {
    let mut at = path;
    loop {
        if fs::metadata(at).is_ok_and(|meta| !meta.is_dir()) {
            return Some(at.to_path_buf());
        }
        match at.parent() {
            Some(parent) if parent != at => at = parent,
            _ => return None,
        }
    }
}

/// Whether `path` sits inside `base` (`within`, `preflight.go:207-213`): both
/// arrive cleaned, so a component walk answers it — an escape would have to
/// spell itself with a leading `..`, which cleaning has already collapsed.
fn within(path: &Path, base: &Path) -> bool {
    path.strip_prefix(base)
        .is_ok_and(|rel| !rel.starts_with(".."))
}

/// The top-level names of a directory (`os.ReadDir` in `preflight.go:125`).
fn entry_names(dir: &Path) -> io::Result<Vec<String>> {
    let entries = fs::read_dir(dir)?;
    let mut names = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => names.push(entry.file_name().to_string_lossy().into_owned()),
            Err(_) => continue,
        }
    }
    Ok(names)
}

/// Says what the target holds that this data does not own, and what it would
/// have to hold to be adopted, so a refusal can be acted on rather than
/// guessed at (`notEmptyDetail`, `preflight.go:227-245`).
fn not_empty_detail(root: RootId, names: &[String]) -> String {
    const SHOWN: usize = 8;
    let mut detail = "that folder holds something else; choose an empty one, \
        or one that already holds this data and it will be pointed at as it is"
        .to_owned();
    let foreign = foreign_entries(root, names);
    if foreign.is_empty() {
        return detail;
    }
    let mut more = String::new();
    let mut listed: Vec<String> = foreign;
    if listed.len() > SHOWN {
        more = format!(" and {} more", listed.len() - SHOWN);
        listed.truncate(SHOWN);
    }
    detail.push_str("; it holds ");
    detail.push_str(&listed.join(", "));
    detail.push_str(&more);
    detail.push_str(", which this data does not own");
    let owned = root_owns(root);
    if !owned.is_empty() {
        detail.push_str(" (this data owns ");
        detail.push_str(&owned.join(", "));
        detail.push(')');
    }
    detail
}

/// Renders a size the way the storage panel shows it (`textutil.HumanBytes`).
pub fn human_bytes(n: i64) -> String {
    const UNIT: i64 = 1024;
    if n < UNIT {
        return format!("{n} B");
    }
    let mut div = UNIT;
    let mut exp = 0usize;
    while exp < 4 && n / div >= UNIT {
        div *= UNIT;
        exp += 1;
    }
    let value = n as f64 / div as f64;
    let scale = ['K', 'M', 'G', 'T', 'P'][exp];
    if value >= 100.0 {
        return format!("{value:.0} {scale}B");
    }
    format!("{value:.1} {scale}B")
}
