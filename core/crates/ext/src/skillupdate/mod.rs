//! Bringing an installed skill back in line with its recorded source folder
//! (port of Go `internal/ext/skillupdate/skillupdate.go`).
//!
//! The updater works on one Reasonix home and only on what the installer left a
//! record of: a `copy`-mode entry whose source is an absolute local folder.
//! Everything else — a link, a remote source, a folder that vanished — answers
//! with its own reason rather than installing something nobody reviewed.
//!
//! There is no plan store and no plan expiry, unlike `ext/configbackup/plan.go`.
//! `apply` repeats the whole read and compares the plan id, so a plan is a
//! statement about the disk at the moment it was shown and nothing more.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use serde::Serialize;
use sha2::{Digest as _, Sha256};

use crate::skill::SKILLS_DIRNAME;
use crate::skilllock::{self, Entry, File, State};

/// The folder the updater stages a new copy in, inside the Reasonix home.
const WORK_DIRNAME: &str = ".skill-update";

/// Caps on the text a plan shows, so a plan stays readable (Go: `maxDiffFile`,
/// `maxDiffTotal`).
const MAX_DIFF_FILE: u64 = 64 << 10;
const MAX_DIFF_TOTAL: i64 = 256 << 10;

/// Why an update did not happen, told apart because each asks for a different
/// thing next: another skill, another install, a re-read, a confirmation, a
/// retry (Go's eight sentinels at `skillupdate.go:24-33`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Not a name the skills folder can hold.
    #[error("skillupdate: not a skill name")]
    BadName,
    /// The lock holds no entry for this skill, so there is no source to read.
    #[error("skillupdate: this skill has no recorded source")]
    NotRecorded,
    /// The entry is a link, a remote source, or the installed copy is not a
    /// folder an update could replace.
    #[error("skillupdate: this skill was not copied from a local folder")]
    NotLocal,
    /// The recorded folder is gone.
    #[error("skillupdate: the source folder is gone")]
    SourceMissing,
    /// Something moved between the plan and the apply.
    #[error("skillupdate: the plan no longer matches what is on disk")]
    Stale,
    /// The installed copy was edited and replacing it needs an explicit yes.
    #[error("skillupdate: the installed copy was edited and overwriting it needs confirmation")]
    NeedsConfirm,
    /// A side of the comparison is past what an install would copy.
    #[error("skillupdate: the skill is too large to update")]
    TooLarge,
    /// The update could not be carried out; `cause` says where.
    #[error("skillupdate: the update could not be carried out{cause}")]
    Failed { cause: String },
}

impl Error {
    fn failed(cause: impl std::fmt::Display) -> Self {
        Error::Failed {
            cause: format!(": {cause}"),
        }
    }
}

/// What one file of the update does, as a plan lists it (Go: `Added`,
/// `Changed`, `Removed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Added,
    Changed,
    Removed,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Added => "added",
            Kind::Changed => "changed",
            Kind::Removed => "removed",
        }
    }
}

/// One file an update would touch (Go `skillupdate.Change`). Code is any file
/// that is not a Markdown document: those are what a person has to read before
/// agreeing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub path: String,
    pub kind: Kind,
    pub code: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub diff: String,
    #[serde(skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub binary: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// What an update would do, as the person is shown it (Go `skillupdate.Plan`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub name: String,
    pub source: String,
    /// A `skilllock::State` word, which the window shows without re-deriving.
    pub state: &'static str,
    pub changes: Vec<Change>,
    pub overwrites_local: bool,
    pub plan_id: String,
}

/// What one apply step does to the disk, injected so a test can make the swap
/// fail part way (Go's package `var rename`, `recordEntry`, `recordRetryPause`).
type Rename = fn(&Path, &Path) -> io::Result<()>;
type Record = fn(&Path, Entry) -> Result<(), skilllock::Error>;

/// Updater works on one Reasonix home.
#[derive(Debug, Clone)]
pub struct Updater {
    pub home: PathBuf,
    rename: Rename,
    record_entry: Record,
    record_retry_pause: Duration,
}

impl Updater {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Updater {
            home: home.into(),
            rename: move_rename,
            record_entry: skilllock::record,
            record_retry_pause: Duration::from_millis(150),
        }
    }

    fn installed_dir(&self, name: &str) -> PathBuf {
        self.home.join(SKILLS_DIRNAME).join(name)
    }

    /// Describes what bringing the installed copy up to the source would change.
    pub fn plan(&self, name: &str) -> Result<Plan, Error> {
        let reading = self.read(name)?;
        reading.plan(name)
    }

    /// Carries out the plan the person saw. The reading is repeated, and anything
    /// that moved since — the source, the installed copy, the recorded source —
    /// makes the plan stale rather than applying something unreviewed.
    pub fn apply(&self, name: &str, plan_id: &str, overwrite_local: bool) -> Result<(), Error> {
        let reading = self.read(name)?;
        let current = reading.plan(name)?;
        if current.plan_id != plan_id {
            return Err(Error::Stale);
        }
        if current.overwrites_local && !overwrite_local {
            return Err(Error::NeedsConfirm);
        }
        if current.changes.is_empty() {
            return self.heal_record(&reading);
        }
        self.swap(&reading)
    }

    /// Reads the record, both trees, and both digests (Go `Updater.read`).
    fn read(&self, name: &str) -> Result<Reading, Error> {
        if !reasonix_contract::skill_name::is_valid_skill_name(name) {
            return Err(Error::BadName);
        }
        let entry = skilllock::find(&self.home, name, "global")
            .ok()
            .flatten()
            .ok_or(Error::NotRecorded)?;
        if entry.mode != "copy" || !skilllock::is_abs(&entry.source) {
            return Err(Error::NotLocal);
        }
        let source = PathBuf::from(&entry.source);
        if !source.is_dir() {
            return Err(Error::SourceMissing);
        }
        let installed = self.installed_dir(name);
        let Ok(info) = std::fs::symlink_metadata(&installed) else {
            return Err(Error::NotLocal);
        };
        if !info.is_dir() {
            return Err(Error::NotLocal);
        }
        let too_large = |err: skilllock::Error| match err {
            skilllock::Error::TooLarge => Error::TooLarge,
            other => Error::failed(other),
        };
        Ok(Reading {
            src: skilllock::tree(&source).map_err(too_large)?,
            inst: skilllock::tree(&installed).map_err(too_large)?,
            src_digest: skilllock::digest(&source).map_err(too_large)?,
            inst_digest: skilllock::digest(&installed).map_err(too_large)?,
            state: skilllock::assess(&entry, &installed),
            entry,
            installed,
        })
    }

    /// Notes the new digest, once more after a short pause: the copy is already
    /// in place, so a record left behind would make it read as edited.
    fn record(&self, reading: &Reading) -> Result<(), Error> {
        let entry = Entry {
            digest: reading.src_digest.clone(),
            installed_at: Utc::now().fixed_offset(),
            ..reading.entry.clone()
        };
        if (self.record_entry)(&self.home, entry.clone()).is_ok() {
            return Ok(());
        }
        std::thread::sleep(self.record_retry_pause);
        if let Err(err) = (self.record_entry)(&self.home, entry) {
            return Err(Error::Failed {
                cause: format!(
                    ": the copy is updated, but the record of it could not be written: {err}"
                ),
            });
        }
        Ok(())
    }

    /// An apply with nothing to change: when the copy already equals the source
    /// but the record still holds an older digest — an update whose record write
    /// failed — this brings the record up to date.
    fn heal_record(&self, reading: &Reading) -> Result<(), Error> {
        if reading.inst_digest != reading.src_digest || reading.entry.digest == reading.src_digest {
            return Ok(());
        }
        self.record(reading)
    }

    /// Stages the source under the work folder, swaps it in by two renames, and
    /// records the result. A failure leaves the old copy exactly as it was.
    fn swap(&self, reading: &Reading) -> Result<(), Error> {
        let work = self.home.join(WORK_DIRNAME);
        reasonix_core::fileutil::mkdir_all_mode(&work, 0o700).map_err(Error::failed)?;
        let stage = mkdir_temp(&work, "new-").map_err(Error::failed)?;
        let outcome = (|| -> Result<(), Error> {
            for file in &reading.src {
                let rel = Path::new(&file.rel);
                materialise(file, &stage.join(rel)).map_err(Error::failed)?;
            }
            if skilllock::digest(&stage).map_err(|err| match err {
                skilllock::Error::TooLarge => Error::TooLarge,
                other => Error::failed(other),
            })? != reading.src_digest
            {
                return Err(Error::Stale);
            }
            let aside = work.join(format!("old-{}", basename(&stage)));
            if let Err(err) = (self.rename)(&reading.installed, &aside) {
                let _ = std::fs::remove_dir_all(&stage);
                return Err(Error::failed(err));
            }
            if let Err(err) = (self.rename)(&stage, &reading.installed) {
                if let Err(back) = (self.rename)(&aside, &reading.installed) {
                    return Err(Error::Failed {
                        cause: format!(
                            ": {err} (and the old copy is kept at {}: {back})",
                            aside.display()
                        ),
                    });
                }
                return Err(Error::failed(err));
            }
            let _ = std::fs::remove_dir_all(&aside);
            self.record(reading)
        })();
        if outcome.is_err() {
            let _ = std::fs::remove_dir_all(&stage);
        }
        outcome
    }
}

fn move_rename(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

fn basename(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `os.MkdirTemp`, bounded by retries rather than a new dependency.
fn mkdir_temp(dir: &Path, prefix: &str) -> io::Result<PathBuf> {
    for _ in 0..16 {
        let mut bytes = [0u8; 6];
        getrandom::fill(&mut bytes).map_err(|err| io::Error::other(err.to_string()))?;
        let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let candidate = dir.join(format!("{prefix}{suffix}"));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::other("could not name a temporary folder"))
}

/// Writes one file the way an install does: new, with ordinary permissions and
/// the executable bit kept (Go `skillupdate.materialise`). An install of a local
/// folder writes its files through the same step.
pub(crate) fn materialise(file: &File, dst: &Path) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        reasonix_core::fileutil::mkdir_all_mode(parent, 0o755)?;
    }
    let bytes = std::fs::read(&file.path)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    let out = options.open(dst)?;
    std::io::Write::write_all(&mut &out, &bytes)?;
    let mode = if file.exec { 0o755 } else { 0o644 };
    reasonix_core::fileutil::set_file_mode(dst, mode)
}

/// What the updater read about one skill: both trees, both digests, and how the
/// record judged them.
#[derive(Debug, Clone)]
struct Reading {
    entry: Entry,
    installed: PathBuf,
    state: State,
    src: Vec<File>,
    inst: Vec<File>,
    src_digest: String,
    inst_digest: String,
}

impl Reading {
    fn plan(&self, name: &str) -> Result<Plan, Error> {
        let (changes, signs) = self.compare()?;
        let mut hasher = Sha256::new();
        for part in [
            name,
            &self.entry.source,
            &self.entry.digest,
            &self.src_digest,
            &self.inst_digest,
            self.state.as_str(),
        ] {
            hasher.update(part.as_bytes());
            hasher.update([0u8]);
        }
        for sign in &signs {
            hasher.update(sign.as_bytes());
            hasher.update([0u8]);
        }
        Ok(Plan {
            name: name.to_owned(),
            source: self.entry.source.clone(),
            state: self.state.as_str(),
            overwrites_local: matches!(self.state, State::LocalEdited | State::Diverged),
            changes,
            plan_id: hex_final(&mut hasher),
        })
    }

    /// Lists every file the update would touch, oldest-named first, within the
    /// plan's display budget (Go `reading.compare`).
    fn compare(&self) -> Result<(Vec<Change>, Vec<String>), Error> {
        let (src, inst) = (by_rel(&self.src), by_rel(&self.inst));
        let mut rels: Vec<&str> = src.keys().chain(inst.keys()).copied().collect();
        rels.sort_unstable();
        rels.dedup();
        let mut budget = MAX_DIFF_TOTAL;
        let mut changes = Vec::new();
        let mut signs = Vec::new();
        for rel in rels {
            let s = src.get(rel);
            let i = inst.get(rel);
            let digest = |f: &File| skilllock::file_digest(&f.path).map_err(Error::failed);
            let (kind, sd, id) = match (s, i) {
                (Some(s), None) => (Kind::Added, digest(s)?, String::new()),
                (None, Some(i)) => (Kind::Removed, String::new(), digest(i)?),
                (Some(s), Some(i)) => {
                    let (sd, id) = (digest(s)?, digest(i)?);
                    if sd == id {
                        continue;
                    }
                    (Kind::Changed, sd, id)
                }
                (None, None) => continue,
            };
            let mut change = Change {
                path: rel.to_owned(),
                kind,
                code: is_code(rel),
                diff: String::new(),
                truncated: false,
                binary: false,
            };
            let (old_text, new_text) = match kind {
                Kind::Added => {
                    let (text, cut) = read_text(s.unwrap(), &mut budget);
                    change.truncated = cut;
                    (String::new(), text)
                }
                Kind::Removed => {
                    let (text, cut) = read_text(i.unwrap(), &mut budget);
                    change.truncated = cut;
                    (text, String::new())
                }
                Kind::Changed => {
                    let (old, _) = read_text(i.unwrap(), &mut budget);
                    let (new, cut) = read_text(s.unwrap(), &mut budget);
                    change.truncated = cut;
                    (old, new)
                }
            };
            if !change.truncated {
                let built = reasonix_core::diff_build::build_change(rel, &old_text, &new_text);
                change.binary = built.binary;
                change.diff = built.diff;
            }
            signs.push(format!("{} {rel} {sd} {id}", kind.as_str()));
            changes.push(change);
        }
        Ok((changes, signs))
    }
}

/// One side of the comparison, indexed by the name the digest uses.
fn by_rel(files: &[File]) -> std::collections::BTreeMap<&str, &File> {
    files.iter().map(|f| (f.rel.as_str(), f)).collect()
}

/// A file past either bound is reported truncated instead of shown cut.
fn read_text(file: &File, budget: &mut i64) -> (String, bool) {
    if file.size > MAX_DIFF_FILE || (file.size as i64) > *budget {
        return (String::new(), true);
    }
    let Ok(bytes) = std::fs::read(&file.path) else {
        return (String::new(), true);
    };
    *budget -= bytes.len() as i64;
    (String::from_utf8_lossy(&bytes).into_owned(), false)
}

/// Only a Markdown document reads as instructions rather than code.
fn is_code(rel: &str) -> bool {
    let lower = rel.to_lowercase();
    !(lower.ends_with(".md") || lower.ends_with(".markdown"))
}

fn hex_final(hasher: &mut Sha256) -> String {
    let mut out = String::with_capacity(64);
    for byte in hasher.finalize_reset() {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests;
