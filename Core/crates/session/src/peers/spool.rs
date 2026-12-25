//! The on-disk peer mail spool (Go `internal/state/peermail`): the live-record
//! directory, the per-session message spool, the seen log and the audit trail.
//!
//! Every file under the root is written by some process of the same user, so a
//! reader treats it as untrusted input: bounded size, regular file only, and the
//! body must agree with the name it is filed under.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Datelike, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// One message's text cap (Go `peermail.MaxBodyBytes`).
pub const MAX_BODY_BYTES: usize = 64 * 1024;
/// The spooled file is the body plus its envelope (Go `maxFileBytes`).
const MAX_FILE_BYTES: u64 = (MAX_BODY_BYTES + 8 * 1024) as u64;
/// A live record is a description, not a payload (Go `maxLiveBytes`).
const MAX_LIVE_BYTES: u64 = 8 * 1024;
/// Chained sends stop here (Go `maxHops`).
pub const MAX_HOPS: i64 = 8;
/// How many taken-in ids one session remembers (Go `seenKeep`).
pub const SEEN_KEEP: usize = 1_000;
/// The sub-directories Go creates under the root, in creation order.
const SUBDIRS: [&str; 4] = ["live", "spool", "seen", "audit"];

/// Who a message is from or for (Go `peermail.Party`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Party {
    #[serde(rename = "session_id")]
    pub session_id: String,
    #[serde(rename = "writer_id", default)]
    pub writer_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
}

/// One spooled message (Go `peermail.Message`). There is no field for an
/// approval, a mode, a write root or a credential, so none can travel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub from: Party,
    pub to: Party,
    #[serde(rename = "sent_at")]
    pub sent_at: String,
    #[serde(default)]
    pub hops: i64,
    #[serde(default)]
    pub body: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub proof: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub seq: u64,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// One running session, as that session published it (Go `peermail.Live`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Live {
    #[serde(rename = "session_id")]
    pub session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instance: String,
    #[serde(
        rename = "writer_id",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub writer_id: String,
    #[serde(rename = "session_path", default)]
    pub session_path: String,
    #[serde(default)]
    pub pid: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hostname: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
    #[serde(rename = "started_at", default)]
    pub started_at: String,
    #[serde(rename = "beat_at", default)]
    pub beat_at: String,
    #[serde(default)]
    pub inbound: String,
}

/// What became of a message on one side (Go `peermail.Decision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Sent,
    Held,
    Approved,
    Released,
    Denied,
    Rejected,
}

/// Why a file was not accepted (Go `peermail.Reason`). An identity, not a
/// sentence; `Empty` stands for Go's "" (the field is omitted on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    #[default]
    Empty,
    Unreadable,
    NotRegular,
    TooLarge,
    Malformed,
    NameMismatch,
    Invalid,
}

impl RejectReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "",
            Self::Unreadable => "unreadable",
            Self::NotRegular => "not_regular",
            Self::TooLarge => "too_large",
            Self::Malformed => "malformed",
            Self::NameMismatch => "name_mismatch",
            Self::Invalid => "invalid",
        }
    }
}

/// A file the reader would not accept (Go `peermail.Rejected`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    pub name: String,
    pub reason: RejectReason,
}

/// One line of the audit trail. It names the parties and says what was decided;
/// it never carries the words of a message, only their length and a digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub receiver: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sender: String,
    #[serde(rename = "id", default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub decision: Decision,
    #[serde(default, skip_serializing_if = "is_empty_reason")]
    pub reason: RejectReason,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub consent: String,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub bytes: usize,
    #[serde(rename = "sha256", default, skip_serializing_if = "String::is_empty")]
    pub sha256: String,
}

fn is_empty_reason(v: &RejectReason) -> bool {
    matches!(v, RejectReason::Empty)
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

/// Why a spool operation did not happen. `Io` carries the path it tried: the
/// spool is shared with other processes, so which name failed is the answer.
#[derive(Debug)]
pub enum SpoolError {
    NoStateDir,
    UnsafeDir(PathBuf),
    Invalid,
    TooLarge,
    Duplicate,
    Io(PathBuf, std::io::Error),
}

impl std::fmt::Display for SpoolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoStateDir => f.write_str("no state directory for the peer spool"),
            Self::UnsafeDir(p) => write!(f, "peer spool path is not private: {}", p.display()),
            Self::Invalid => f.write_str("invalid peer message"),
            Self::TooLarge => f.write_str("peer message too large"),
            Self::Duplicate => f.write_str("peer message id already spooled"),
            Self::Io(p, e) => write!(f, "peer spool {} : {e}", p.display()),
        }
    }
}

impl std::error::Error for SpoolError {}

/// Every identity this package turns into a path component: no separator, no
/// dot-only name, no leading dot (Go `idPattern`).
pub fn valid_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 || !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// Keeps the text and drops what could pass for terminal or framing control:
/// every control character except newline and tab, and the bidirectional marks
/// that reorder what the reader sees (Go `cleanBody`).
pub fn clean_body(s: &str) -> String {
    s.chars()
        .filter(|c| *c == '\n' || *c == '\t' || (!c.is_control() && !bidi_control(*c)))
        .collect()
}

fn bidi_control(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// The audit's stand-in for a message body (Go `peermail.Digest`).
pub fn digest(body: &str) -> String {
    hex_lower(&Sha256::digest(body.as_bytes()))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
        out.push(char::from_digit((b & 0x0f) as u32, 16).unwrap_or('0'));
    }
    out
}

/// The address a session is filed under: a digest of its canonical path (Go
/// `sessionPeerKey`). The file stem alone repeats across projects.
pub fn session_peer_key(path: &str) -> String {
    if path.trim().is_empty() {
        return String::new();
    }
    let canonical = reasonix_state::sessionstore::session::canonical_session_path(path);
    let sum = Sha256::digest(canonical.as_bytes());
    format!("s-{}", hex_lower(&sum[..8]))
}

/// Now, in the shape Go writes a `time.Time` as JSON.
pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// An instant from epoch milliseconds, in the same shape.
pub fn rfc3339_at(epoch_ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(epoch_ms)
        .unwrap_or_else(|| DateTime::<Utc>::from(UNIX_EPOCH))
        .to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

pub(crate) fn parse_at(stamp: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(stamp)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// The peers directory under the state root (Go `peermail.Dir`).
pub struct Spool {
    root: PathBuf,
}

impl std::fmt::Debug for Spool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Spool")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl Spool {
    /// Makes the directory private to this user if it is not there, and refuses
    /// one that is a link or a file: a spool another account can write is not
    /// one a sender can be trusted through.
    pub fn open(root: &Path) -> Result<Self, SpoolError> {
        if root.as_os_str().is_empty() || root.to_string_lossy().trim().is_empty() {
            return Err(SpoolError::NoStateDir);
        }
        // Vet before creating: `create_dir_all` through a linked root would build
        // the spool wherever that link points.
        vet_existing(root)?;
        std::fs::create_dir_all(root).map_err(|e| SpoolError::Io(root.to_path_buf(), e))?;
        for sub in SUBDIRS {
            let path = root.join(sub);
            std::fs::create_dir_all(&path).map_err(|e| SpoolError::Io(path.clone(), e))?;
            vet_private(&path)?;
        }
        vet_private(root)?;
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The files one receiver's spool holds, by name. The reader's own view of
    /// what is filed there, used by a caller that must count a leftover.
    pub fn spool_names(&self, session_id: &str) -> Vec<String> {
        if !valid_id(session_id) {
            return Vec::new();
        }
        let dir = self.spool_dir(session_id);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut names = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    fn spool_dir(&self, session_id: &str) -> PathBuf {
        self.root.join("spool").join(session_id)
    }

    /// Writes this runtime's live record, replacing its previous one.
    pub fn publish_live(&self, l: &Live) -> Result<(), SpoolError> {
        if !live_is_valid(l) {
            return Err(SpoolError::Invalid);
        }
        let bytes =
            serde_json::to_vec(l).map_err(|e| SpoolError::Io(self.root.clone(), io_of(e)))?;
        let path = self
            .root
            .join("live")
            .join(format!("{}.json", l.session_id));
        write_private(&path, &bytes)
    }

    /// Returns the records the caller's check says are alive, plus every file it
    /// would not accept. A record whose name is not its own session id is
    /// skipped as forged: the name is what a sender addressed.
    pub fn list_live(&self, alive: impl Fn(&Live) -> bool) -> (Vec<Live>, Vec<Rejected>) {
        self.scan(&self.root.join("live"), MAX_LIVE_BYTES, |name, l: &Live| {
            if l.session_id != name {
                return Verdict::Reject(RejectReason::NameMismatch);
            }
            if !live_is_valid(l) {
                return Verdict::Reject(RejectReason::Invalid);
            }
            if alive(l) {
                return Verdict::Keep;
            }
            Verdict::Skip
        })
    }

    /// Withdraws a runtime's record on a clean close.
    pub fn remove_live(&self, session_id: &str) -> Result<(), SpoolError> {
        if !valid_id(session_id) {
            return Err(SpoolError::Invalid);
        }
        let path = self.root.join("live").join(format!("{session_id}.json"));
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(SpoolError::Io(path, e)),
        }
    }

    /// Withdraws the record only while it still belongs to `instance`: a session
    /// rebuilt in place is published by its replacement before the old one
    /// closes, and the old one must not take that record down with it.
    pub fn remove_live_if(&self, session_id: &str, instance: &str) -> Result<(), SpoolError> {
        if !valid_id(session_id) {
            return Err(SpoolError::Invalid);
        }
        let path = self.root.join("live").join(format!("{session_id}.json"));
        let Ok(live) = read_json::<Live>(&path, MAX_LIVE_BYTES) else {
            return Ok(());
        };
        if live.instance != instance {
            return Ok(());
        }
        self.remove_live(session_id)
    }

    /// Puts one message into the receiver's spool. The file is written under a
    /// hidden name, synced, and linked into place, so a reader sees all of it or
    /// none of it, and an id already spooled is refused rather than replaced.
    pub fn send(&self, m: &Message) -> Result<(), SpoolError> {
        let mut m = m.clone();
        m.body = clean_body(&m.body);
        validate_message(&m)?;
        let bytes =
            serde_json::to_vec(&m).map_err(|e| SpoolError::Io(self.root.clone(), io_of(e)))?;
        let dir = self.spool_dir(&m.to.session_id);
        std::fs::create_dir_all(&dir).map_err(|e| SpoolError::Io(dir.clone(), e))?;
        vet_private(&dir)?;
        let tmp = dir.join(format!(".tmp-{}", m.id));
        let final_path = dir.join(format!("{}.json", m.id));
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(SpoolError::Duplicate);
            }
            Err(e) => return Err(SpoolError::Io(tmp, e)),
        };
        let written = file
            .write_all(&bytes)
            .and_then(|()| file.flush())
            .and_then(|()| file.sync_all());
        drop(file);
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(SpoolError::Io(tmp, e));
        }
        let linked = std::fs::hard_link(&tmp, &final_path);
        let _ = std::fs::remove_file(&tmp);
        match linked {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(SpoolError::Duplicate),
            Err(e) => Err(SpoolError::Io(final_path, e)),
        }
    }

    /// Removes hidden temporary files older than `older_than`. A sender that
    /// crashed between creating one and linking it leaves it behind, and until
    /// it goes a retry under the same id is refused as a duplicate.
    pub fn sweep_temp(&self, session_id: &str, older_than: Duration) {
        if !valid_id(session_id) {
            return;
        }
        let dir = self.spool_dir(session_id);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        let deadline = SystemTime::now() - older_than;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with(".tmp-") {
                continue;
            }
            let Ok(info) = entry.metadata() else { continue };
            if !info.is_file() {
                continue;
            }
            let Ok(modified) = info.modified() else {
                continue;
            };
            if modified < deadline {
                let _ = std::fs::remove_file(dir.join(name));
            }
        }
    }

    /// Reads the messages addressed to `session_id`, oldest name first. A file
    /// that is not a message addressed here under its own id is reported and
    /// left: the spool is shared with other processes, and a name a reader used
    /// to find a body must be the body's own.
    pub fn pending(&self, session_id: &str) -> (Vec<Message>, Vec<Rejected>) {
        if !valid_id(session_id) {
            return (Vec::new(), Vec::new());
        }
        let dir = self.spool_dir(session_id);
        let (mut out, rejected) = self.scan(&dir, MAX_FILE_BYTES, |name, m: &Message| {
            if m.id != name || m.to.session_id != session_id {
                return Verdict::Reject(RejectReason::NameMismatch);
            }
            if validate_message(m).is_err() {
                return Verdict::Reject(RejectReason::Invalid);
            }
            Verdict::Keep
        });
        // Send cleans a body, but a file is whatever a process of this user wrote.
        for m in &mut out {
            m.body = clean_body(&m.body);
        }
        (out, rejected)
    }

    /// Reports that `session_id` already took this message in, which is how a
    /// message left in the spool by a crash is not delivered twice.
    pub fn seen(&self, session_id: &str, id: &str) -> bool {
        self.seen_ids(session_id).iter().any(|s| s == id)
    }

    /// Records the message as taken in and removes it from the spool, in that
    /// order: a crash between the two leaves a file that is skipped, never one
    /// that is delivered again.
    pub fn ack(&self, session_id: &str, id: &str) -> Result<(), SpoolError> {
        if !valid_id(session_id) || !valid_id(id) {
            return Err(SpoolError::Invalid);
        }
        let mut ids = self.seen_ids(session_id);
        ids.push(id.to_owned());
        if ids.len() > SEEN_KEEP {
            ids = ids.split_off(ids.len() - SEEN_KEEP);
        }
        let body = ids.join("\n") + "\n";
        let path = self.root.join("seen").join(format!("{session_id}.log"));
        write_private(&path, body.as_bytes())?;
        let message = self.spool_dir(session_id).join(format!("{id}.json"));
        match std::fs::remove_file(&message) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(SpoolError::Io(message, e)),
        }
    }

    fn seen_ids(&self, session_id: &str) -> Vec<String> {
        if !valid_id(session_id) {
            return Vec::new();
        }
        let path = self.root.join("seen").join(format!("{session_id}.log"));
        let data = match std::fs::read(&path) {
            Ok(d) => d,
            Err(_) => return Vec::new(),
        };
        String::from_utf8_lossy(&data)
            .lines()
            .map(str::trim)
            .filter(|l| valid_id(l))
            .map(str::to_owned)
            .collect()
    }

    /// Appends one record to the month's file. The trail names the parties and
    /// says what was decided, so reading it reveals no conversation.
    pub fn audit(&self, r: &AuditRecord) -> Result<(), SpoolError> {
        let stamp = if r.at.trim().is_empty() {
            now_rfc3339()
        } else {
            r.at.clone()
        };
        let Some(at) = parse_at(&stamp) else {
            return Err(SpoolError::Invalid);
        };
        let dir = self.root.join("audit");
        std::fs::create_dir_all(&dir).map_err(|e| SpoolError::Io(dir.clone(), e))?;
        vet_private(&dir)?;
        let line = serde_json::to_vec(&AuditRecord {
            at: stamp,
            ..r.clone()
        })
        .map_err(|e| SpoolError::Io(dir.clone(), io_of(e)))?;
        let path = dir.join(format!("{}.jsonl", at.format("%Y-%m")));
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| SpoolError::Io(path.clone(), e))?;
        file.write_all(&line)
            .and_then(|()| file.write_all(b"\n"))
            .map_err(|e| SpoolError::Io(path, e))
    }

    /// Reads the audit records at or after `since`, oldest month file first. A
    /// month file that is missing or has a damaged line contributes what it can:
    /// the trail is a record of what happened, and a gap in it must not stop a
    /// reader. The walk stops at the current month, so a record stamped beyond
    /// now sits outside the trail rather than erroring in it.
    pub fn audit_since(&self, since: &str) -> Vec<AuditRecord> {
        let Some(since_at) = parse_at(since) else {
            return Vec::new();
        };
        let start = since_at.date_naive();
        let end = Utc::now().date_naive();
        let dir = self.root.join("audit");
        let mut out = Vec::new();
        let (mut year, mut mon) = (start.year(), start.month());
        while (year, mon) <= (end.year(), end.month()) {
            let name = format!("{year:04}-{mon:02}");
            mon += 1;
            if mon == 13 {
                mon = 1;
                year += 1;
            }
            let Ok(data) = std::fs::read(dir.join(format!("{name}.jsonl"))) else {
                continue;
            };
            for line in String::from_utf8_lossy(&data).lines() {
                let Ok(r) = serde_json::from_str::<AuditRecord>(line) else {
                    continue;
                };
                if parse_at(&r.at).is_some_and(|at| at >= since_at) {
                    out.push(r);
                }
            }
        }
        out
    }

    /// Walks one directory's visible `.json` files in name order — the order a
    /// reader takes messages in.
    fn scan<T, F>(&self, dir: &Path, limit: u64, mut verdict: F) -> (Vec<T>, Vec<Rejected>)
    where
        T: serde::de::DeserializeOwned,
        F: FnMut(&str, &T) -> Verdict,
    {
        let mut out = Vec::new();
        let mut rejected = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return (out, rejected);
        };
        let mut names = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".json") && !n.starts_with('.'))
            .collect::<Vec<_>>();
        names.sort();
        for name in names {
            let stem = name[..name.len() - 5].to_owned();
            let path = dir.join(&name);
            let value = match read_json::<T>(&path, limit) {
                Ok(v) => v,
                Err(reason) => {
                    rejected.push(Rejected { name, reason });
                    continue;
                }
            };
            match verdict(&stem, &value) {
                Verdict::Keep => out.push(value),
                Verdict::Skip => {}
                Verdict::Reject(reason) => rejected.push(Rejected { name, reason }),
            }
        }
        (out, rejected)
    }
}

/// What one file of a shared directory is to a reader.
enum Verdict {
    Keep,
    Skip,
    Reject(RejectReason),
}

fn io_of(e: serde_json::Error) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

/// A directory a reader will trust: a real directory, never a link (Go
/// `checkPrivate`; the per-OS ownership vet is platform-owned, so it is not
/// re-derived here).
fn vet_existing(path: &Path) -> Result<(), SpoolError> {
    let Ok(info) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    if info.file_type().is_symlink() || !info.is_dir() {
        return Err(SpoolError::UnsafeDir(path.to_path_buf()));
    }
    Ok(())
}

fn vet_private(path: &Path) -> Result<(), SpoolError> {
    let info =
        std::fs::symlink_metadata(path).map_err(|e| SpoolError::Io(path.to_path_buf(), e))?;
    if info.file_type().is_symlink() || !info.is_dir() {
        return Err(SpoolError::UnsafeDir(path.to_path_buf()));
    }
    Ok(())
}

fn write_private(path: &Path, data: &[u8]) -> Result<(), SpoolError> {
    reasonix_core::fileutil::atomic_write_file_strict(path, data, 0o600)
        .map_err(|e| SpoolError::Io(path.to_path_buf(), e))
}

/// Reads one regular file under a size bound; a link or a device is never
/// followed.
fn read_json<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> Result<T, RejectReason> {
    let info = std::fs::symlink_metadata(path).map_err(|_| RejectReason::Unreadable)?;
    if info.file_type().is_symlink() || !info.is_file() {
        return Err(RejectReason::NotRegular);
    }
    if info.len() > limit {
        return Err(RejectReason::TooLarge);
    }
    let data = std::fs::read(path).map_err(|_| RejectReason::Unreadable)?;
    if data.len() as u64 > limit {
        return Err(RejectReason::TooLarge);
    }
    serde_json::from_slice(&data).map_err(|_| RejectReason::Malformed)
}

/// Checks a message the way both the sender and the reader do.
pub fn validate_message(m: &Message) -> Result<(), SpoolError> {
    if !valid_id(&m.id) || !valid_id(&m.from.session_id) || !valid_id(&m.to.session_id) {
        return Err(SpoolError::Invalid);
    }
    for writer in [&m.from.writer_id, &m.to.writer_id] {
        if !writer.is_empty() && !valid_id(writer) {
            return Err(SpoolError::Invalid);
        }
    }
    if m.hops < 0 || m.hops > MAX_HOPS || m.body.trim().is_empty() {
        return Err(SpoolError::Invalid);
    }
    if m.body.len() > MAX_BODY_BYTES {
        return Err(SpoolError::TooLarge);
    }
    Ok(())
}

fn live_is_valid(l: &Live) -> bool {
    valid_id(&l.session_id)
        && (l.writer_id.is_empty() || valid_id(&l.writer_id))
        && matches!(l.inbound.as_str(), "hold" | "refuse")
}
