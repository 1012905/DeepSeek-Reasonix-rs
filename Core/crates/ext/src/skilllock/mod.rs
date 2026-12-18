//! The install record: `skills.lock`, the analog of Go `internal/ext/skilllock`.
//!
//! The record remembers where an installed skill came from, so a copy
//! installed from a source folder can be told apart from that folder. It lives
//! beside the skills folder, inside the Reasonix home the host refuses to
//! grant for writing: the agent can neither edit it nor the installed copy it
//! describes. Whether a skill is in step with its source is a comparison of
//! three digests (installed now, installed then, source now); a missing or
//! unreadable record, an unreadable source, or a remote one reads as unknown,
//! never as in step.
//!
//! The home arrives as a parameter on every entry point because `reasonix-ext`
//! may not reach `reasonix-config`, which owns the path roots
//! (`xtask/src/deps.rs`). Producers land here first; no frontend reads the lock
//! until the skills routes mount.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, FixedOffset, Offset, TimeZone, Timelike, Utc};
use serde::de::{self, Deserializer};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// The lock's name inside the Reasonix home (Go: `FileName`).
pub const FILE_NAME: &str = "skills.lock";

/// The only lock generation this build reads (Go: `version`).
const VERSION: i64 = 1;

/// A skill past this many files is not digested: the listing reads every
/// recorded source on each refresh, so an unbounded folder stalls it.
pub const MAX_FILES: usize = 400;

/// The byte ceiling beside [`MAX_FILES`]; matches what an install copies.
pub const MAX_BYTES: u64 = 20 << 20;

/// One installed skill and where its content came from (Go: `Entry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub scope: String,
    /// An absolute folder, or a URL for a remote source.
    pub source: String,
    /// `copy` or `link`.
    pub mode: String,
    /// Content digest of what was installed.
    pub digest: String,
    #[serde(rename = "installedAt", with = "go_time", default = "go_time::zero")]
    pub installed_at: DateTime<FixedOffset>,
}

/// The lock's on-disk shape. Field order is the wire order Go wrote.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LockFile {
    #[serde(default)]
    version: i64,
    #[serde(default, deserialize_with = "entries_accepting_null")]
    entries: Vec<Entry>,
}

/// Go marshals a nil entry list as `null`; that file is a valid empty lock.
fn entries_accepting_null<'de, D>(d: D) -> Result<Vec<Entry>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<Vec<Entry>>::deserialize(d)?.unwrap_or_default())
}

/// Go's `time.Time` JSON: `RFC3339Nano`, whose fraction is the significant
/// digits of the nanoseconds and whose zone is the offset the time carries.
/// chrono's `AutoSi` instead picks a milli/micro/nano bucket and zero-pads it,
/// so it writes `.140857900` and `Z` where Go writes `.1408579` and `+08:00`.
mod go_time {
    use super::*;

    pub fn serialize<S: Serializer>(v: &DateTime<FixedOffset>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&rfc3339_nano(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<FixedOffset>, D::Error> {
        let raw = Option::<String>::deserialize(d)?;
        match raw {
            Some(raw) => DateTime::parse_from_rfc3339(&raw).map_err(de::Error::custom),
            None => Ok(zero()),
        }
    }

    /// Go's zero `time.Time`, what a missing or null `installedAt` decodes to.
    pub fn zero() -> DateTime<FixedOffset> {
        Utc.with_ymd_and_hms(1, 1, 1, 0, 0, 0)
            .unwrap()
            .fixed_offset()
    }

    pub(super) fn rfc3339_nano(v: &DateTime<FixedOffset>) -> String {
        let naive = v.naive_local();
        let nano = naive.nanosecond();
        let frac = match nano {
            0 => String::new(),
            nano => format!(".{}", format!("{nano:09}").trim_end_matches('0')),
        };
        let off = v.offset().fix().local_minus_utc();
        let zone = if off == 0 {
            "Z".to_owned()
        } else {
            let (sign, off) = if off < 0 { ('-', -off) } else { ('+', off) };
            format!("{sign}{:02}:{:02}", off / 3600, (off % 3600) / 60)
        };
        format!("{}{frac}{zone}", naive.format("%Y-%m-%dT%H:%M:%S"))
    }
}

/// Why an operation did not produce an answer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A lock that exists but cannot be trusted: it does not parse, or names a
    /// version this build does not know. A missing file is not an error.
    #[error("skilllock: the lock cannot be read: {cause}")]
    Unreadable { cause: String },
    /// A skill folder past [`MAX_FILES`] or [`MAX_BYTES`].
    #[error("skilllock: the skill is too large to digest")]
    TooLarge,
    /// A filesystem failure outside the lock's own trust decision.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Encoding the lock failed, which only a non-representable value can do.
    #[error("skilllock: the lock could not be encoded: {0}")]
    Encode(#[from] serde_json::Error),
}

impl Error {
    fn unreadable(cause: impl fmt::Display) -> Self {
        Self::Unreadable {
            cause: cause.to_string(),
        }
    }
}

/// Where the lock for a Reasonix home lives (Go: `Path`).
pub fn path(reasonix_home: &Path) -> PathBuf {
    reasonix_home.join(FILE_NAME)
}

fn read(lock: &Path) -> Result<LockFile, Error> {
    let raw = match fs::read(lock) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(LockFile {
                version: VERSION,
                entries: Vec::new(),
            });
        }
        Err(err) => return Err(Error::unreadable(err)),
    };
    let f: LockFile = match serde_json::from_slice(&raw) {
        Ok(f) => f,
        Err(err) => return Err(Error::unreadable(err)),
    };
    if f.version != VERSION {
        return Err(Error::Unreadable {
            cause: format!("version {} is not version {VERSION}", f.version),
        });
    }
    Ok(f)
}

/// What the lock holds. An unreadable lock is reported rather than read as
/// empty, so a caller can say "unknown" instead of "nothing recorded".
pub fn entries(reasonix_home: &Path) -> Result<Vec<Entry>, Error> {
    Ok(read(&path(reasonix_home))?.entries)
}

/// The entry for one skill, if the lock has one; lock order decides the match.
pub fn find(reasonix_home: &Path, name: &str, scope: &str) -> Result<Option<Entry>, Error> {
    Ok(entries(reasonix_home)?
        .into_iter()
        .find(|e| e.name == name && e.scope == scope))
}

/// Adds or replaces the entry for a skill. A lock that cannot be read is
/// replaced by one holding just this entry: refusing to write would leave every
/// later install unrecorded, and the old content could not be trusted either.
pub fn record(reasonix_home: &Path, entry: Entry) -> Result<(), Error> {
    let mut f = read(&path(reasonix_home)).unwrap_or_default();
    f.version = VERSION;
    f.entries
        .retain(|o| !(o.name == entry.name && o.scope == entry.scope));
    f.entries.push(entry);
    sort_entries(&mut f.entries);
    write(&path(reasonix_home), &f)
}

/// Drops the entry for a skill that was uninstalled. An unreadable lock is a
/// success: there is nothing left to forget, and writing over it would invent a
/// record nobody made.
pub fn forget(reasonix_home: &Path, name: &str, scope: &str) -> Result<(), Error> {
    let mut f = match read(&path(reasonix_home)) {
        Ok(f) => f,
        Err(_) => return Ok(()),
    };
    let before = f.entries.len();
    f.entries.retain(|o| !(o.name == name && o.scope == scope));
    if f.entries.len() == before {
        return Ok(());
    }
    write(&path(reasonix_home), &f)
}

/// Recorded order is deterministic: scope, then name.
fn sort_entries(entries: &mut [Entry]) {
    entries.sort_by(|a, b| a.scope.cmp(&b.scope).then_with(|| a.name.cmp(&b.name)));
}

fn write(lock: &Path, f: &LockFile) -> Result<(), Error> {
    let mut raw = serde_json::to_vec_pretty(f)?;
    raw.push(b'\n');
    if let Some(dir) = lock.parent() {
        reasonix_core::fileutil::mkdir_all_mode(dir, 0o700)?;
    }
    reasonix_core::fileutil::atomic_write_file(lock, &raw, 0o600)?;
    Ok(())
}

/// One file of a skill as an install materialises it (Go: `File`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// Slash-separated, relative to the skill root; this is the digest's name.
    pub rel: String,
    /// Where its bytes are read from.
    pub path: PathBuf,
    pub size: u64,
    pub exec: bool,
}

/// Lists a skill folder the way an install copies it: regular files, a link
/// that resolves to a regular file inside the folder as that file, and nothing
/// else; a `.git` folder is not part of a skill.
pub fn tree(root: &Path) -> Result<Vec<File>, Error> {
    let base = fs::canonicalize(root)?;
    let mut walk = TreeWalk::default();
    if base.is_dir() {
        walk.dir(&base, &base)?;
    } else if base.is_file() {
        walk.visit(&base, &base, &base)?;
    }
    walk.files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(walk.files)
}

#[derive(Debug, Default)]
struct TreeWalk {
    files: Vec<File>,
    total: u64,
}

impl TreeWalk {
    fn dir(&mut self, base: &Path, dir: &Path) -> Result<(), Error> {
        let mut entries = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                // A `.git` folder is never part of a skill, on any spelling.
                if path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(".git"))
                {
                    continue;
                }
                self.dir(base, &path)?;
                continue;
            }
            if kind.is_symlink() {
                // A link that escapes, is broken, or lands on a non-regular
                // file is left out, never followed.
                match contained_target(base, &path) {
                    Some(target) => self.visit(base, &path, &target)?,
                    None => continue,
                }
                continue;
            }
            self.visit(base, &path, &path)?;
        }
        Ok(())
    }

    fn visit(&mut self, base: &Path, at: &Path, src: &Path) -> Result<(), Error> {
        let Ok(meta) = fs::metadata(src) else {
            return Ok(());
        };
        if !meta.is_file() {
            return Ok(());
        }
        let rel = rel_slash(base, at)?;
        self.total = self.total.saturating_add(meta.len());
        if self.files.len() >= MAX_FILES || self.total > MAX_BYTES {
            return Err(Error::TooLarge);
        }
        self.files.push(File {
            rel,
            path: src.to_path_buf(),
            size: meta.len(),
            exec: is_exec(&meta),
        });
        Ok(())
    }
}

/// The link's target when it is a regular file inside the root, else nothing.
fn contained_target(base: &Path, link: &Path) -> Option<PathBuf> {
    let target = fs::canonicalize(link).ok()?;
    target.strip_prefix(base).ok()?;
    Some(target)
}

/// Go's `filepath.Rel` plus `ToSlash`: the digest names files in slash form.
fn rel_slash(base: &Path, at: &Path) -> Result<String, Error> {
    let rest = at.strip_prefix(base).map_err(|err| {
        Error::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "cannot relate {} to {}: {err}",
                at.display(),
                base.display()
            ),
        ))
    })?;
    let parts = if rest.as_os_str().is_empty() {
        String::from(".")
    } else if cfg!(windows) {
        rest.to_string_lossy().replace('\\', "/")
    } else {
        rest.to_string_lossy().into_owned()
    };
    Ok(parts)
}

/// The permission bits alone decide this.
#[cfg(unix)]
fn is_exec(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

/// Go's `Mode()` on Windows yields no exec bit either (0o666/0o444), so a flat
/// false is parity there rather than a gap.
#[cfg(not(unix))]
fn is_exec(_meta: &fs::Metadata) -> bool {
    false
}

/// The sha256 of one file's bytes, lowercase hex (Go: `FileDigest`).
pub fn file_digest(path: &Path) -> Result<String, Error> {
    Ok(hex_sha256(&fs::read(path)?))
}

/// The content digest of a skill: its [`tree`] by relative path and file
/// bytes, or the one file itself. Names and bytes are in it and nothing about
/// time or permissions, so a copy digests the same as its source.
pub fn digest(path: &Path) -> Result<String, Error> {
    let info = fs::metadata(path)?;
    let mut h = Sha256::new();
    let mut add = |rel: &str, at: &Path| -> Result<(), Error> {
        let sum = file_digest(at)?;
        h.update(rel.as_bytes());
        h.update([0u8]);
        h.update(sum.as_bytes());
        Ok(())
    };
    if !info.is_dir() {
        if info.len() > MAX_BYTES {
            return Err(Error::TooLarge);
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        add(&name, path)?;
        return Ok(hex_final(&mut h));
    }
    for f in tree(path)? {
        add(&f.rel, &f.path)?;
    }
    Ok(hex_final(&mut h))
}

fn hex_sha256(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex_final(&mut h)
}

fn hex_final(h: &mut Sha256) -> String {
    let mut out = String::with_capacity(64);
    for byte in h.finalize_reset() {
        fmt::write(&mut out, format_args!("{byte:02x}")).expect("writing to a String cannot fail");
    }
    out
}

/// How an installed skill stands against its recorded source (Go: `State`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Neither side has moved since the install.
    Synced,
    /// The source moved on; the installed copy is as installed.
    SourceChanged,
    /// The installed copy was changed; the source is as installed.
    LocalEdited,
    /// Both moved.
    Diverged,
    /// The recorded folder is gone.
    SourceMissing,
    /// Nothing trustworthy to compare: no record, a damaged lock, a remote
    /// source, or an unreadable side.
    Unknown,
}

impl State {
    /// The wire spelling, which the frontend reads verbatim (snake_case).
    pub fn as_str(self) -> &'static str {
        match self {
            State::Synced => "synced",
            State::SourceChanged => "source_changed",
            State::LocalEdited => "local_edited",
            State::Diverged => "diverged",
            State::SourceMissing => "source_missing",
            State::Unknown => "unknown",
        }
    }
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Compares what was installed with what is installed now and with the source
/// now. A link-mode skill is its source, so it is synced by construction.
pub fn assess(entry: &Entry, installed: &Path) -> State {
    if entry.digest.is_empty() || entry.source.is_empty() {
        return State::Unknown;
    }
    if entry.mode == "link" {
        return match fs::metadata(&entry.source) {
            Ok(_) => State::Synced,
            Err(_) => State::SourceMissing,
        };
    }
    if !is_abs(&entry.source) {
        return State::Unknown;
    }
    match fs::metadata(&entry.source) {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return State::SourceMissing,
        Err(_) => return State::Unknown,
    }
    let Ok(now) = digest(installed) else {
        return State::Unknown;
    };
    let Ok(src) = digest(Path::new(&entry.source)) else {
        return State::Unknown;
    };
    let local = now != entry.digest;
    let upstream = src != entry.digest;
    if local && upstream {
        State::Diverged
    } else if local {
        State::LocalEdited
    } else if upstream {
        State::SourceChanged
    } else {
        State::Synced
    }
}

/// Go's `filepath.IsAbs`, which reads a leading separator as absolute even on
/// Windows, where [`Path::is_absolute`] additionally demands a drive.
pub(crate) fn is_abs(p: &str) -> bool {
    p.starts_with('/') || p.starts_with('\\') || Path::new(p).is_absolute()
}

#[cfg(test)]
mod tests;
