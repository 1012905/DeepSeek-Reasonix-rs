//! Relocating one root: copy, prove, commit, reclaim (Go `internal/state/storage/move.go`).
//!
//! The order is the guarantee. Everything before the commit can be abandoned
//! and leaves the runtime on its original data; from the commit on there is
//! only retry, because the configuration already points at the copy. The move
//! always copies rather than renaming: a rename is one atomic step only on the
//! same volume, and a half-declared destination is not recoverable the way a
//! half-copied one is (`move.go` carries no rename arm either).

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use reasonix_core::fileutil;
use sha2::{Digest, Sha256};

use crate::edit_lock::{self, ConfigEditLocks, EditLockError};
use crate::model::Config;
use crate::roots::{self, RootEnv, RootId};
use crate::save::SaveError;
use crate::storage::survey::Cancel;

use super::marker::{MARKER_NAME, now, write_marker};
use super::move_journal::{Journal, Phase, clear_journal, write_journal};
use super::preflight::{Plan, RefusalCode};

/// How many times a copy re-takes what a running process changed after the
/// first pass before the move gives up (`maxCatchUpRounds`, `move.go:69`).
pub const MAX_CATCH_UP_ROUNDS: usize = 3;

/// The mode Go's `os.MkdirAll` calls carry (`move.go:92`, `move.go:246`).
const DIR_MODE: u32 = 0o755;

/// Where a move is and how far it got (`Progress`, `move.go:51-57`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub bytes: i64,
    pub total: i64,
    pub files: i64,
    pub detail: String,
}

/// Why a move stopped, as classes (`move.go:61-65` and the failure paths).
/// `Interrupted` and `SourceChanging` are the reference's two sentinels; a
/// refusal travels with the code that produced it, never a sentence to match.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MoveError {
    /// The plan still carried refusals; the first one's code and detail
    /// (`move.go:77-79`).
    #[error("storage: move refused: {detail}")]
    Refused { code: RefusalCode, detail: String },
    /// The caller stopped waiting before the commit; nothing was changed
    /// (`ErrMoveInterrupted`, `move.go:61`).
    #[error("storage: move interrupted before commit")]
    Interrupted,
    /// The source changed faster than the copy caught up; nothing was committed
    /// (`ErrSourceChanging`, `move.go:65`, decorated at `move.go:351`).
    #[error(
        "storage: the folder being moved keeps changing while it is copied: {stale} files still differ (first: {first})"
    )]
    SourceChanging { stale: usize, first: String },
    /// A filesystem step refused. `kind` is the identity; the message is for
    /// reading.
    #[error("storage: {what} {path}: {message}")]
    Fault {
        what: &'static str,
        path: String,
        message: String,
        kind: io::ErrorKind,
    },
    /// The copy is complete but the destination refuses to say so
    /// (`move.go:116`, `move.go:161`).
    #[error("storage: {dir} cannot record what it holds: {message}")]
    Marker { dir: String, message: String },
    /// The copy was proved and the pointer then refused (`move.go:126`).
    #[error("storage: copy verified but the location could not be recorded: {source}")]
    Commit {
        #[source]
        source: CommitFailure,
    },
    /// An adopt's single write refused (`move.go:164`).
    #[error("storage: the location could not be recorded: {source}")]
    Repoint {
        #[source]
        source: CommitFailure,
    },
}

/// Why the configuration would not take the pointer (`commitLocation`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CommitFailure {
    /// Nothing resolves to a user config to write into (`move.go:468`).
    #[error("no user config to record the location in")]
    NoUserConfig,
    /// The edit lock refused.
    #[error("take the config edit lock: {0}")]
    Lock(String),
    /// The root table refused the relocation itself.
    #[error(transparent)]
    Root(#[from] crate::roots::StorageError),
    /// The saved file refused.
    #[error(transparent)]
    Save(#[from] SaveError),
}

fn fault(what: &'static str, path: &Path, error: io::Error) -> MoveError {
    MoveError::Fault {
        what,
        path: path.to_string_lossy().into_owned(),
        message: error.to_string(),
        kind: error.kind(),
    }
}

/// `filepath.Join(dir, "")` is `dir`; `PathBuf::join("")` is not, so every
/// rooted join goes through here (the sole-occupant case names the root with
/// the empty entry, `move.go:176`).
fn under(root: &Path, rel: &Path) -> PathBuf {
    match rel.as_os_str().is_empty() {
        true => root.to_path_buf(),
        false => root.join(rel),
    }
}

/// Relocates a root: copy, prove the copy, then point the configuration at it
/// (`Move`, `move.go:76`). The running process keeps reading the old location —
/// open catalogs hold handles that cannot move underneath them — so the new
/// one takes effect on the next launch.
pub fn move_root(
    binding: &RootEnv,
    plan: &Plan,
    cancel: &Cancel,
    report: &mut dyn FnMut(&Progress),
) -> Result<(), MoveError> {
    if let Some(first) = plan.refusals.first() {
        return Err(MoveError::Refused {
            code: first.code,
            detail: first.detail.clone(),
        });
    }
    if plan.adopt {
        return adopt(binding, plan, report);
    }
    let mut journal = Journal {
        root: plan.root,
        from: plan.from.clone(),
        to: plan.to.clone(),
        phase: Phase::Copying,
        started: now(),
        updated: String::new(),
    };
    write_journal(binding, &mut journal).map_err(|error| fault("journal", &journal.to, error))?;
    fileutil::mkdir_all_mode(&plan.to, DIR_MODE)
        .map_err(|error| fault("create", &plan.to, error))?;

    let owned = present_entries(&plan.from, &moved_entries(plan.root));
    let mut copied = 0i64;
    for entry in &owned {
        let mut copier = Copier {
            total: plan.bytes,
            already: copied,
            copied: 0,
            files: 0,
        };
        copier.copy_entry(
            cancel,
            &under(&plan.from, Path::new(entry)),
            &under(&plan.to, Path::new(entry)),
            report,
        )?;
        copied += copier.copied;
    }

    journal.phase = Phase::Verifying;
    report(&Progress {
        phase: Phase::Verifying,
        bytes: copied,
        total: plan.bytes,
        ..Default::default()
    });
    write_journal(binding, &mut journal).map_err(|error| fault("journal", &journal.to, error))?;
    let seen = settle_copy(cancel, &owned, plan, report)?;

    // Recorded once the copy is proved and before the configuration is: a
    // marker means this folder is complete, which is what lets a later run
    // point at it when the configuration naming it is gone (`move.go:112-117`).
    write_marker(&plan.to, plan.root, &plan.from.to_string_lossy()).map_err(|error| {
        MoveError::Marker {
            dir: plan.to.to_string_lossy().into_owned(),
            message: error.to_string(),
        }
    })?;

    journal.phase = Phase::Committed;
    write_journal(binding, &mut journal).map_err(|error| fault("journal", &journal.to, error))?;
    commit_location(binding, plan.root, &plan.to).map_err(|source| MoveError::Commit { source })?;
    report(&Progress {
        phase: Phase::Committed,
        bytes: copied,
        total: plan.bytes,
        ..Default::default()
    });

    // Reclaiming is the one step allowed to fail quietly: the move already
    // succeeded, and a source that could not be deleted is wasted space rather
    // than lost data (`move.go:130-146`).
    if let Some(changed) = changed_since(&plan.from, &owned, &seen) {
        report(&Progress {
            phase: Phase::Done,
            bytes: copied,
            total: plan.bytes,
            detail: format!(
                "moved; the old folder was written to after the copy was checked, so it was kept instead of deleted: {changed}"
            ),
            ..Default::default()
        });
        journal.phase = Phase::Done;
        let _ = write_journal(binding, &mut journal);
        return Ok(());
    }
    if reclaim_owned(&plan.from, &owned).is_err() {
        report(&Progress {
            phase: Phase::Done,
            bytes: copied,
            total: plan.bytes,
            detail: "moved; the old folder could not be removed and can be deleted by hand"
                .to_owned(),
            ..Default::default()
        });
        journal.phase = Phase::Done;
        let _ = write_journal(binding, &mut journal);
        return Ok(());
    }
    journal.phase = Phase::Done;
    let _ = write_journal(binding, &mut journal);
    report(&Progress {
        phase: Phase::Done,
        bytes: copied,
        total: plan.bytes,
        ..Default::default()
    });
    clear_journal(binding).map_err(|error| fault("journal", &plan.to, error))
}

/// Points a root at data already sitting in the target (`adopt`, `move.go:158`).
/// There is nothing to copy, verify or reclaim, and so nothing to journal: an
/// interrupted adopt changed nothing, and the single write it does is the write
/// an ordinary move ends with.
fn adopt(
    binding: &RootEnv,
    plan: &Plan,
    report: &mut dyn FnMut(&Progress),
) -> Result<(), MoveError> {
    report(&Progress {
        phase: Phase::Adopting,
        total: plan.bytes,
        ..Default::default()
    });
    write_marker(&plan.to, plan.root, &plan.from.to_string_lossy()).map_err(|error| {
        MoveError::Marker {
            dir: plan.to.to_string_lossy().into_owned(),
            message: error.to_string(),
        }
    })?;
    commit_location(binding, plan.root, &plan.to)
        .map_err(|source| MoveError::Repoint { source })?;
    report(&Progress {
        phase: Phase::Done,
        bytes: plan.bytes,
        total: plan.bytes,
        ..Default::default()
    });
    Ok(())
}

/// What this move may touch: the root's declared entries, or the single empty
/// name meaning the directory itself when the root has it alone (`move.go:172`).
fn moved_entries(id: RootId) -> Vec<String> {
    let owned = roots::root_owns(id);
    match owned.is_empty() {
        true => vec![String::new()],
        false => owned,
    }
}

/// Keeps the entries that actually exist, so every later step works on one
/// list: a root that never grew a stats folder has nothing to copy, verify, or
/// reclaim there (`presentEntries`, `move.go:182`).
fn present_entries(from: &Path, entries: &[String]) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| fs::metadata(under(from, Path::new(entry))).is_ok())
        .cloned()
        .collect()
}

/// The running copy of one entry's tree, with the progress counters Go keeps
/// in the `WalkDir` closure (`copyTree`, `move.go:225`).
struct Copier {
    total: i64,
    already: i64,
    copied: i64,
    files: i64,
}

impl Copier {
    fn copy_entry(
        &mut self,
        cancel: &Cancel,
        from: &Path,
        to: &Path,
        report: &mut dyn FnMut(&Progress),
    ) -> Result<(), MoveError> {
        let meta = fs::symlink_metadata(from).map_err(|error| fault("copy", from, error))?;
        if meta.is_dir() {
            fileutil::mkdir_all_mode(to, DIR_MODE).map_err(|error| fault("copy", to, error))?;
            self.copy_children(cancel, from, to, true, report)
        } else if meta.is_file() {
            self.copy_one(from, to, report)
        } else {
            Ok(())
        }
    }

    fn copy_children(
        &mut self,
        cancel: &Cancel,
        src: &Path,
        dst: &Path,
        top: bool,
        report: &mut dyn FnMut(&Progress),
    ) -> Result<(), MoveError> {
        if cancel.is_cancelled() {
            return Err(MoveError::Interrupted);
        }
        let entries = fs::read_dir(src).map_err(|error| fault("copy", src, error))?;
        for entry in entries {
            if cancel.is_cancelled() {
                return Err(MoveError::Interrupted);
            }
            let entry = entry.map_err(|error| fault("copy", src, error))?;
            let name = entry.file_name();
            // A marker names a location, so it never travels: one at the
            // destination has to mean the copy that landed there finished.
            if top && name == MARKER_NAME {
                continue;
            }
            let kind = entry
                .file_type()
                .map_err(|error| fault("copy", src, error))?;
            // A link is not data this root declared, and following it writes
            // outside the tree the journal speaks for.
            if kind.is_symlink() || !kind.is_dir() && !kind.is_file() {
                continue;
            }
            let child_src = entry.path();
            let child_dst = dst.join(&name);
            if kind.is_dir() {
                fileutil::mkdir_all_mode(&child_dst, DIR_MODE)
                    .map_err(|error| fault("copy", &child_dst, error))?;
                self.copy_children(cancel, &child_src, &child_dst, false, report)?;
                continue;
            }
            self.copy_one(&child_src, &child_dst, report)?;
        }
        Ok(())
    }

    fn copy_one(
        &mut self,
        from: &Path,
        to: &Path,
        report: &mut dyn FnMut(&Progress),
    ) -> Result<(), MoveError> {
        let info = fs::metadata(from).map_err(|error| fault("copy", from, error))?;
        let size = i64::try_from(info.len()).unwrap_or(i64::MAX);
        // A file already present at the right size is left alone, which is what
        // makes a second run finish an interrupted first one (`move.go:252`).
        if fs::metadata(to).is_ok_and(|existing| existing.len() == info.len()) {
            self.copied += size;
            self.files += 1;
            return Ok(());
        }
        copy_file(from, to)?;
        self.copied += size;
        self.files += 1;
        report(&Progress {
            phase: Phase::Copying,
            bytes: self.already + self.copied,
            total: self.total,
            files: self.files,
            ..Default::default()
        });
        Ok(())
    }
}

/// Copies through a temp written beside the target, renamed into place, so an
/// interrupted copy never leaves a short file the size check would accept as
/// done (`copyFile`, `move.go:268`).
fn copy_file(from: &Path, to: &Path) -> Result<(), MoveError> {
    let parent = to.parent().unwrap_or(Path::new("."));
    let mut src = fs::File::open(from).map_err(|error| fault("copy", from, error))?;
    let (mut tmp, tmp_path) = fileutil::create_temp_file(parent, ".reasonix-move-", "")
        .map_err(|e| fault("copy", to, e))?;
    let settled = (|| -> io::Result<()> {
        io::copy(&mut src, &mut tmp)?;
        tmp.sync_all()?;
        drop(src);
        drop(tmp);
        let perms = fs::metadata(from)?.permissions();
        fs::set_permissions(&tmp_path, perms)?;
        fileutil::replace_file(&tmp_path, to)
    })();
    if let Err(error) = settled {
        let _ = fileutil::remove(&tmp_path);
        return Err(fault("copy", to, error));
    }
    Ok(())
}

/// What a source file looked like when its copy was proved (`seenFile`,
/// `move.go:310-313`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileMark {
    size: i64,
    modified: SystemTime,
}

/// Proves every source file arrived byte for byte, re-copying what a
/// still-running process wrote after the first pass (`settleCopy`,
/// `move.go:320`). Size alone would accept a torn copy that landed on the same
/// length, and this is the last check before the source is deleted.
fn settle_copy(
    cancel: &Cancel,
    owned: &[String],
    plan: &Plan,
    report: &mut dyn FnMut(&Progress),
) -> Result<BTreeMap<PathBuf, FileMark>, MoveError> {
    let mut round = 0usize;
    loop {
        let mut seen: BTreeMap<PathBuf, FileMark> = BTreeMap::new();
        let mut stale: Vec<String> = Vec::new();
        let mut verified = 0i64;
        let mut files = 0i64;
        for entry in owned {
            let from = under(&plan.from, Path::new(entry));
            let to = under(&plan.to, Path::new(entry));
            for (rel, size, modified) in walk_files(cancel, &from)? {
                let same = same_bytes(&under(&from, &rel), &under(&to, &rel))?;
                verified += size;
                files += 1;
                report(&Progress {
                    phase: Phase::Verifying,
                    bytes: verified,
                    total: plan.bytes,
                    files,
                    ..Default::default()
                });
                if same {
                    seen.insert(under(&from, &rel), FileMark { size, modified });
                } else {
                    stale.push(under(Path::new(entry), &rel).to_string_lossy().into_owned());
                }
            }
        }
        if stale.is_empty() {
            return Ok(seen);
        }
        if round == MAX_CATCH_UP_ROUNDS {
            return Err(MoveError::SourceChanging {
                stale: stale.len(),
                first: stale[0].clone(),
            });
        }
        report(&Progress {
            phase: Phase::Verifying,
            bytes: verified,
            total: plan.bytes,
            files,
            detail: format!(
                "{} files changed while they were being copied; copying them again",
                stale.len()
            ),
        });
        for rel in &stale {
            let src = plan.from.join(rel);
            match fs::metadata(&src) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(fault("copy", &src, error)),
                Ok(_) => {}
            }
            copy_file(&src, &plan.to.join(rel))?;
        }
        round += 1;
    }
}

/// Every regular file under `root` except a marker at its top, as
/// `(relative path, size, modified)` (`walkFiles`, `move.go:374`). A file that
/// vanishes between listing and stat was deleted by the running process, which
/// is not a copy failure; links and irregular files are not this root's data.
fn walk_files(cancel: &Cancel, root: &Path) -> Result<Vec<(PathBuf, i64, SystemTime)>, MoveError> {
    let mut out = Vec::new();
    let meta = match fs::symlink_metadata(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(error) => return Err(fault("verify", root, error)),
        Ok(meta) => meta,
    };
    if meta.is_file() {
        out.push(mark_rel(PathBuf::new(), &meta));
        return Ok(out);
    }
    if meta.is_dir() {
        walk_children(cancel, root, Path::new(""), true, &mut out)?;
    }
    Ok(out)
}

fn walk_children(
    cancel: &Cancel,
    dir: &Path,
    prefix: &Path,
    top: bool,
    out: &mut Vec<(PathBuf, i64, SystemTime)>,
) -> Result<(), MoveError> {
    if cancel.is_cancelled() {
        return Err(MoveError::Interrupted);
    }
    let entries = fs::read_dir(dir).map_err(|error| fault("verify", dir, error))?;
    for entry in entries {
        if cancel.is_cancelled() {
            return Err(MoveError::Interrupted);
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let name = entry.file_name();
        if top && name == MARKER_NAME {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|error| fault("verify", dir, error))?;
        if kind.is_symlink() {
            continue;
        }
        let rel = prefix.join(&name);
        let path = entry.path();
        if kind.is_dir() {
            walk_children(cancel, &path, &rel, false, out)?;
            continue;
        }
        if !kind.is_file() {
            continue;
        }
        let meta = match path.metadata() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(fault("verify", &path, error)),
            Ok(meta) => meta,
        };
        if meta.is_file() {
            out.push(mark_rel(rel, &meta));
        }
    }
    Ok(())
}

fn mark_rel(rel: PathBuf, meta: &fs::Metadata) -> (PathBuf, i64, SystemTime) {
    (
        rel,
        i64::try_from(meta.len()).unwrap_or(i64::MAX),
        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
    )
}

/// Whether the file at `dst` holds exactly what `src` holds (`sameBytes`,
/// `move.go:409`): a destination not there yet is a difference to copy, and a
/// source that is gone is treated as equal because nothing is left to prove.
fn same_bytes(src: &Path, dst: &Path) -> Result<bool, MoveError> {
    let source = match file_digest(src) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Ok(digest) => digest,
        Err(error) => return Err(fault("digest", src, error)),
    };
    match file_digest(dst) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Ok(digest) => Ok(digest == source),
        Err(error) => Err(fault("verify", dst, error)),
    }
}

fn file_digest(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut sum = Sha256::new();
    let mut buffer = [0u8; 64 << 10];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        sum.update(&buffer[..read]);
    }
    let digest = sum.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest.iter() {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

/// Names the first file under the owned entries that is new or differs from
/// what the proof saw (`changedSince`, `move.go:431`). The runtime keeps
/// writing to the old location until it restarts, so anything written after
/// the proof exists nowhere else and must not be deleted with the rest.
fn changed_since(
    from: &Path,
    owned: &[String],
    seen: &BTreeMap<PathBuf, FileMark>,
) -> Option<String> {
    for entry in owned {
        let root = under(from, Path::new(entry));
        let marks = walk_files(&Cancel::new(), &root).unwrap_or_default();
        for (rel, size, modified) in marks {
            let known = seen
                .get(&under(&root, &rel))
                .is_some_and(|was| was.size == size && was.modified == modified);
            if !known {
                return Some(under(Path::new(entry), &rel).to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// Removes only what was copied, so a root sharing its directory leaves the
/// neighbour's files exactly where they were (`reclaimOwned`, `move.go:210`).
/// The marker goes with them: a location this root has left must stop claiming
/// to hold it.
fn reclaim_owned(from: &Path, owned: &[String]) -> Result<(), MoveError> {
    for entry in owned {
        let path = under(from, Path::new(entry));
        remove_tree(&path).map_err(|error| fault("reclaim", &path, error))?;
    }
    let marker = from.join(MARKER_NAME);
    fileutil::remove(&marker).map_err(|error| fault("reclaim", &marker, error))
}

fn remove_tree(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(meta) if meta.is_dir() => match fs::remove_dir_all(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        },
        Ok(_) => fileutil::remove(path),
    }
}

/// Records the new location through the ordinary config editor, so a
/// relocation is an edit like any other and survives later rewrites
/// (`commitLocation`, `move.go:465`). Go's `InvalidateStorageDirs` has no
/// counterpart: this crate re-resolves a `RootEnv` on every call, so writing
/// the file is what changes what the next read answers.
pub(super) fn commit_location(
    binding: &RootEnv,
    root: RootId,
    dir: &Path,
) -> Result<(), CommitFailure> {
    let path = binding.user_config_path();
    if path.as_os_str().is_empty() {
        return Err(CommitFailure::NoUserConfig);
    }
    let _locks = lock_edit(binding, &path)?;
    let mut config = Config::load_for_edit(&path);
    config.set_storage_dir(root.as_str(), &dir.to_string_lossy())?;
    config.save_to_in(binding, &path)?;
    Ok(())
}

fn lock_edit(binding: &RootEnv, path: &Path) -> Result<ConfigEditLocks, CommitFailure> {
    edit_lock::lock_file_edit(binding, path).map_err(lock_failure)
}

fn lock_failure(error: EditLockError) -> CommitFailure {
    CommitFailure::Lock(error.to_string())
}
