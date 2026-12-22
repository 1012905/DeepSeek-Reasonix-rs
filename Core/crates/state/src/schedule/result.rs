//! What a finished run leaves for a person, bounded and cleaned on the way in.

use std::fs;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use reasonix_contract::go_struct;
use reasonix_contract::gojson::is_zero_bool;
use reasonix_core::fileutil::{atomic_write_file_strict, mkdir_all_mode};
use serde::{Deserialize, Serialize};
use unicode_general_category::{get_general_category, GeneralCategory};

use super::error::Error;
use super::store::{ReadCapped, Store, read_capped};
use super::types::run_index;
use super::wire::{deserialize_time, serialize_time, zero_time};

/// Go `schedule.MaxReportBytes`.
pub const MAX_REPORT_BYTES: usize = 16 << 10;
/// Go `schedule.MaxResults`.
pub const MAX_RESULTS: usize = 100;
/// Go `observe.MaxPending`: the most parked records one stored result keeps.
pub const MAX_RESULT_PENDING: usize = 32;

const MAX_PENDING_SUMMARY: usize = 1 << 10;
const MAX_PENDING_DETAIL: usize = 4 << 10;
const MAX_SESSION_PATH: usize = 1 << 10;
const RESULTS_DIR: &str = "results";
const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

fn hex_sha256_prefix(bytes: &[u8], take: usize) -> String {
    let sum = <sha2::Sha256 as sha2::Digest>::digest(bytes);
    let mut out = String::with_capacity(take * 2);
    for byte in sum.iter().take(take) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn decode_pending<'de, D>(deserializer: D) -> std::result::Result<Vec<Pending>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec<Pending>>::deserialize(deserializer)?.unwrap_or_default())
}

fn is_zero_count(v: &usize) -> bool {
    *v == 0
}

go_struct! {
    /// Go `observe.Pending`: one thing a person has to decide, stored as data.
    pub struct Pending: PendingWire {
        #[serde(rename = "id", default)]
        pub id: String,
        #[serde(rename = "kind", default)]
        pub kind: String,
        #[serde(rename = "source", default)]
        pub source: String,
        #[serde(rename = "summary", default)]
        pub summary: String,
        #[serde(rename = "detail", default, skip_serializing_if = "String::is_empty")]
        pub detail: String,
        #[serde(rename = "untrusted", default)]
        pub untrusted: bool,
        #[serde(rename = "risk", default)]
        pub risk: String,
        #[serde(rename = "digest", default)]
        pub digest: String,
        #[serde(rename = "created_at", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time")]
        pub created_at: DateTime<Utc>,
        #[serde(rename = "expires_at", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time")]
        pub expires_at: DateTime<Utc>,
    }
}

go_struct! {
    /// Go `observe.Posture`: the confinement a run record carries.
    pub struct Posture: PostureWire {
        #[serde(rename = "name", default)]
        pub name: String,
        #[serde(rename = "enforcement", default)]
        pub enforcement: String,
        #[serde(rename = "sandbox", default)]
        pub sandbox: String,
        #[serde(rename = "remote_content", default)]
        pub remote_content: bool,
    }
}

go_struct! {
    /// Go `schedule.Result`: a run's final report and what it parked. Every string
    /// is sanitized on the way in and `report_untrusted` stays set on model text, so
    /// a reader never has to remember to do either.
    pub struct RunResult: RunResultWire {
        #[serde(rename = "triggerId", default)]
        pub trigger_id: String,
        #[serde(rename = "report", default)]
        pub report: String,
        #[serde(rename = "reportUntrusted", default)]
        pub report_untrusted: bool,
        #[serde(rename = "reportTruncated", default, skip_serializing_if = "is_zero_bool")]
        pub report_truncated: bool,
        #[serde(rename = "pending", default, deserialize_with = "decode_pending")]
        pub pending: Vec<Pending>,
        #[serde(rename = "pendingDropped", default, skip_serializing_if = "is_zero_count")]
        pub pending_dropped: usize,
        #[serde(rename = "posture", default)]
        pub posture: Posture,
        #[serde(rename = "sessionPath", default, skip_serializing_if = "String::is_empty")]
        pub session_path: String,
        #[serde(rename = "recordedAt", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time")]
        pub recorded_at: DateTime<Utc>,
    }
}

impl Store {
    fn results_dir(&self) -> PathBuf {
        self.dir().join(RESULTS_DIR)
    }

    /// Go `Store.PutResult`: records the result of a run that is still in flight,
    /// under the transaction lock. A run that already settled (reaped while the
    /// child was slow) takes no result.
    pub fn put_result(&self, id: &str, r: RunResult) -> std::result::Result<(), Error> {
        let mut r = bound_result(r);
        r.trigger_id = id.to_string();
        let path = self.results_dir().join(result_name(id));
        let dir = self.results_dir();
        self.locked(|store| {
            let (manifest, _) = store.load_locked()?;
            let idx = run_index(&manifest, id).ok_or(Error::RunNotFound)?;
            if !manifest.runs[idx].in_flight() {
                return Err(Error::RunSettled);
            }
            r.recorded_at = store.clock();
            r.session_path = store.session_path_or_empty(&r.session_path);
            let data =
                reasonix_contract::gojson::marshal(&r).map_err(|source| Error::Encode {
                    path: path.clone(),
                    source,
                })?;
            mkdir_all_mode(&dir, DIR_MODE).map_err(|source| Error::Io {
                op: "results dir",
                path: dir.clone(),
                source,
            })?;
            atomic_write_file_strict(&path, data.as_bytes(), FILE_MODE).map_err(|source| {
                Error::Io {
                    op: "write result",
                    path: path.clone(),
                    source,
                }
            })?;
            store.prune_results(&path);
            Ok(())
        })
    }

    /// Go `Store.GetResult`: the stored result of a run.
    pub fn get_result(&self, id: &str) -> std::result::Result<RunResult, Error> {
        let path = self.results_dir().join(result_name(id));
        self.locked(|_| match read_capped(&path) {
            ReadCapped::Missing => Err(Error::ResultNotFound),
            ReadCapped::Failed(source) => Err(Error::Io {
                op: "read result",
                path: path.clone(),
                source,
            }),
            ReadCapped::Oversize => Err(Error::ResultNotFound),
            ReadCapped::Bytes(data) => serde_json::from_slice::<RunResult>(&data)
                .ok()
                .filter(|r| r.trigger_id == id)
                .ok_or(Error::ResultNotFound),
        })
    }

    /// Go `Store.sessionPathOrEmpty`: keeps a reported session path only when it
    /// names a transcript in a sessions directory under the state root, so a reader
    /// that opens it cannot be pointed at credentials or trusted state.
    pub(super) fn session_path_or_empty(&self, p: &str) -> String {
        let candidate = Path::new(p);
        let jsonl = candidate.extension() == Some("jsonl".as_ref());
        if p.is_empty() || !candidate.is_absolute() || !jsonl {
            return String::new();
        }
        let Some(parent) = candidate.parent() else {
            return String::new();
        };
        let Some(root_parent) = self.dir().parent() else {
            return String::new();
        };
        let Ok(root) = fs::canonicalize(root_parent) else {
            return String::new();
        };
        let Ok(dir) = fs::canonicalize(parent) else {
            return String::new();
        };
        if !inside_sessions_dir(&dir) || !under(&root, &dir) {
            return String::new();
        }
        p.to_string()
    }

    /// Go `Store.pruneResults`: the oldest results beyond the ring bound go first.
    fn prune_results(&self, keep: &Path) {
        let dir = self.results_dir();
        let Ok(entries) = fs::read_dir(&dir) else {
            return;
        };
        let mut files: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
        let mut total = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() || path.extension().map(|e| e != "json").unwrap_or(true) {
                continue;
            }
            total += 1;
            if path.file_name() == keep.file_name() {
                continue;
            }
            files.push((path, meta.modified().unwrap_or(std::time::UNIX_EPOCH)));
        }
        if total <= MAX_RESULTS {
            return;
        }
        files.sort_by_key(|(_, at)| *at);
        let drop_count = (files.len() + 1).saturating_sub(MAX_RESULTS);
        for (path, _) in files.into_iter().take(drop_count) {
            let _ = fs::remove_file(path);
        }
    }
}

/// Go `schedule.resultName`: the sha256 prefix of the trigger id, so an id that
/// carries a path separator still names one safe file.
pub(super) fn result_name(trigger_id: &str) -> String {
    let mut name = hex_sha256_prefix(trigger_id.as_bytes(), 16);
    name.push_str(".json");
    name
}

/// Go `schedule.boundResult`.
fn bound_result(mut r: RunResult) -> RunResult {
    r.report_untrusted = true;
    r.report = sanitize_stored(&r.report);
    if r.report.len() > MAX_REPORT_BYTES {
        r.report = cut_utf8(&r.report, MAX_REPORT_BYTES);
        r.report_truncated = true;
    }
    r.session_path = cut_utf8(&sanitize_stored(&r.session_path), MAX_SESSION_PATH);
    r.posture.remote_content = false;
    if r.pending.len() > MAX_RESULT_PENDING {
        r.pending_dropped = r.pending.len() - MAX_RESULT_PENDING;
        r.pending.truncate(MAX_RESULT_PENDING);
    }
    for p in &mut r.pending {
        p.summary = cut_utf8(&sanitize_stored(&p.summary), MAX_PENDING_SUMMARY);
        p.detail = cut_utf8(&sanitize_stored(&p.detail), MAX_PENDING_DETAIL);
        p.source = cut_utf8(&sanitize_stored(&p.source), MAX_PENDING_SUMMARY);
        if !p.detail.is_empty() {
            p.untrusted = true;
        }
    }
    r
}

/// Go `schedule.ClipReport`: cuts to the report bound at a character boundary and
/// says whether it cut.
pub fn clip_report(s: &str) -> (String, bool) {
    if s.len() <= MAX_REPORT_BYTES {
        return (s.to_string(), false);
    }
    (cut_utf8(s, MAX_REPORT_BYTES), true)
}

/// Go `schedule.cutUTF8`: a byte bound that never splits a character.
fn cut_utf8(s: &str, limit: usize) -> String {
    if s.len() <= limit {
        return s.to_string();
    }
    let mut end = limit;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Go `observe.Sanitize` (`textutil.SanitizeStored`): stored text keeps its lines
/// and loses every control and invisible character, so a report cannot reorder a
/// row or hide what it says.
pub(super) fn sanitize_stored(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mask = hidden_mask(&chars);
    let mut out = String::with_capacity(s.len());
    for (c, hidden) in chars.iter().zip(&mask) {
        if matches!(c, '\t' | '\n') {
            out.push(*c);
            continue;
        }
        if !hidden {
            out.push(*c);
        }
    }
    out
}

/// Go `textutil.hiddenMask`: a mark is hidden once more than the cap rides one
/// base, so overstruck text cannot paint over what it reports.
const MAX_MARKS_PER_BASE: usize = 6;

fn hidden_mask(rs: &[char]) -> Vec<bool> {
    let mut mask = vec![false; rs.len()];
    let mut run = 0usize;
    for (i, &c) in rs.iter().enumerate() {
        mask[i] = hidden_rune(c);
        if mask[i] {
            continue;
        }
        if marks(c) {
            run += 1;
            mask[i] = run > MAX_MARKS_PER_BASE;
        } else {
            run = 0;
        }
    }
    mask
}

/// A character that carries no visible width: controls other than tab and newline,
/// the format class (bidi overrides, zero-width joiners, BOM, tag characters), the
/// line and paragraph separators, and the variation and annotation selectors.
fn hidden_rune(c: char) -> bool {
    if c.is_control() {
        return true;
    }
    if matches!(
        get_general_category(c),
        GeneralCategory::Format | GeneralCategory::Surrogate | GeneralCategory::PrivateUse
    ) {
        return true;
    }
    let p = c as u32;
    matches!(p, 0x2028 | 0x2029 | 0x2800)
        || (0xFE00..=0xFE0F).contains(&p)
        || (0xE0100..=0xE01EF).contains(&p)
}

/// Go's `unicode.In(r, unicode.Mn, unicode.Me)`.
fn marks(c: char) -> bool {
    matches!(
        get_general_category(c),
        GeneralCategory::NonspacingMark | GeneralCategory::EnclosingMark
    )
}

/// The last component must be a sessions directory, as the state root lays them out.
fn inside_sessions_dir(dir: &Path) -> bool {
    matches!(
        dir.components().next_back(),
        Some(Component::Normal(name)) if name == "sessions"
    )
}

/// Go's `filepath.Rel(root, dir)`, rejecting the root itself and any escape from it.
fn under(root: &Path, dir: &Path) -> bool {
    match dir.strip_prefix(root) {
        Ok(rel) => !rel.as_os_str().is_empty() && !rel.starts_with(".."),
        Err(_) => false,
    }
}
