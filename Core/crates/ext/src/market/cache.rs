//! The last good browse answer, kept on disk under the cache root (Go
//! `internal/ext/market/cache.go`). Only anonymous reads reach it, so nothing
//! here is per-account.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Why a listing came from disk instead of the registry (Go's two causes). The
/// shell's mirror declares exactly these two spellings.
pub const CACHE_CAUSE_UNREACHABLE: &str = "unreachable";
pub const CACHE_CAUSE_BAD_RESPONSE: &str = "bad_response";

/// The stored-entry layout this port reads and writes.
const ENTRY_VERSION: i64 = 1;
const MAX_ENTRIES: usize = 200;
const MAX_BYTES: u64 = 8 << 20;
const MAX_AGE_SECONDS: i64 = 7 * 24 * 60 * 60;
const FRESH_FOR: Duration = Duration::from_secs(60);
/// A timestamp ahead of this build's clock by more than an hour is not a copy
/// this cache will serve.
const FUTURE_TOLERANCE_SECONDS: i64 = 60 * 60;

/// The clock the cache reads, so a test can move time without waiting (Go
/// replaces `cacheNow`).
pub(super) use super::MarketClock as Clock;

/// Marks an answer that is the last good copy of what the registry said, not
/// what it says now (Go `market.CacheNote`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheNote {
    pub cached_at: String,
    pub cause: String,
}

/// One stored answer and the validators the registry gave with it. `fetched_at`
/// is kept as the wire's own RFC 3339 text, so a copy an earlier build wrote is
/// readable by this one.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Entry {
    #[serde(rename = "v")]
    pub version: i64,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    pub fetched_at: String,
    pub body: Value,
}

/// Trimming is shared across every cache in the process; readers and writers
/// need no lock because each file is replaced whole.
static PRUNE_LOCK: Mutex<()> = Mutex::new(());

pub(super) struct DiskCache {
    dir: PathBuf,
    now: Clock,
}

impl DiskCache {
    pub(super) fn new(root: &Path, now: Clock) -> Self {
        Self {
            dir: root.join("market"),
            now,
        }
    }

    /// The directory answers are kept under, so a client can rebuild itself over
    /// the same root.
    pub(super) fn root(&self) -> PathBuf {
        self.dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(&self.dir)
            .to_path_buf()
    }

    /// The instant this cache judges an answer against.
    pub(super) fn now(&self) -> DateTime<Utc> {
        (self.now)()
    }

    /// The file one stored answer lives in.
    pub(super) fn file(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }

    /// The identity of one anonymous request: host, path, and the query in the
    /// order the encoder writes it.
    pub(super) fn key(&self, host: &str, path: &str, encoded_query: &str) -> String {
        let mut sum = Sha256::new();
        sum.update(b"market-cache/v1\n");
        sum.update(host.as_bytes());
        sum.update(b"\n");
        sum.update(path.as_bytes());
        sum.update(b"\n");
        sum.update(encoded_query.as_bytes());
        sum.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Whether a stored answer is inside the window a plain read serves from.
    pub(super) fn fresh(&self, entry: &Entry) -> bool {
        match written_at(entry) {
            Some(at) => match self.now().signed_duration_since(at).to_std() {
                Ok(age) => age < FRESH_FOR,
                Err(_) => false,
            },
            None => false,
        }
    }

    /// Reads one stored answer, dropping anything this build cannot trust: the
    /// wrong version, a key that does not match its own file, a body that is not
    /// JSON, an answer past the age window, or a timestamp from far in the future.
    pub(super) fn load(&self, key: &str) -> Option<Entry> {
        let raw = std::fs::read(self.file(key)).ok()?;
        if raw.len() as u64 > MAX_BYTES {
            return None;
        }
        let entry: Entry = serde_json::from_slice(&raw).ok()?;
        if entry.version != ENTRY_VERSION || entry.key != key {
            return None;
        }
        let age = self.now().signed_duration_since(written_at(&entry)?);
        if age.num_seconds() > MAX_AGE_SECONDS || age.num_seconds() < -FUTURE_TOLERANCE_SECONDS {
            return None;
        }
        Some(entry)
    }

    /// Keeps an answer with the validators the registry sent alongside it.
    pub(super) fn store(
        &self,
        key: &str,
        etag: Option<&str>,
        last_modified: Option<&str>,
        body: Value,
    ) {
        let entry = Entry {
            version: ENTRY_VERSION,
            key: key.to_owned(),
            etag: etag.map(str::to_owned).filter(|v| !v.is_empty()),
            last_modified: last_modified.map(str::to_owned).filter(|v| !v.is_empty()),
            fetched_at: self.now().to_rfc3339(),
            body,
        };
        self.write(&entry);
    }

    /// Rewrites a stored answer with a fresh timestamp, which is what a 304
    /// means: the bytes are still current.
    pub(super) fn touch(&self, entry: &Entry) {
        let mut held = entry.clone();
        held.fetched_at = self.now().to_rfc3339();
        self.write(&held);
    }

    fn write(&self, entry: &Entry) {
        let raw = match serde_json::to_vec(entry) {
            Ok(raw) if (raw.len() as u64) <= MAX_BYTES => raw,
            _ => return,
        };
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        if atomic_write(&self.file(&entry.key), &raw).is_err() {
            return;
        }
        self.prune();
    }

    pub(super) fn remove(&self, key: &str) {
        let _ = std::fs::remove_file(self.file(key));
    }

    /// Drops answers past the age window, then the oldest until the directory is
    /// inside both the entry count and the byte budget.
    fn prune(&self) {
        let _guard = PRUNE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Ok(items) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let now = self.now();
        let mut kept: Vec<(PathBuf, i64, u64)> = Vec::new();
        let mut total: u64 = 0;
        for item in items.flatten() {
            let path = item.path();
            if !is_cache_file(&path) {
                continue;
            }
            let Ok(info) = item.metadata() else { continue };
            let modified = info
                .modified()
                .ok()
                .map(DateTime::<Utc>::from)
                .unwrap_or(now);
            if now.signed_duration_since(modified).num_seconds() > MAX_AGE_SECONDS {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            total = total.saturating_add(info.len());
            kept.push((path, modified.timestamp(), info.len()));
        }
        kept.sort_by_key(|(_, stamp, _)| *stamp);
        let mut dropped = 0;
        while dropped < kept.len() && (kept.len() - dropped > MAX_ENTRIES || total > MAX_BYTES) {
            total = total.saturating_sub(kept[dropped].2);
            let _ = std::fs::remove_file(&kept[dropped].0);
            dropped += 1;
        }
    }
}

/// A cache file is exactly a 64-hex-digit name: nothing else in the directory is
/// this cache's to trim.
fn is_cache_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    stem.len() == 64
        && stem
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
}

/// When a stored answer was written; an unreadable stamp is not an answer this
/// cache will vouch for.
fn written_at(entry: &Entry) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&entry.fetched_at)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// An answer the registry marked private or not to be kept, which is how it
/// labels anything tied to an identity (Go `noStore`).
pub(super) fn no_store(cache_control: Option<&str>) -> bool {
    let Some(line) = cache_control else {
        return false;
    };
    line.split(',').any(|part| {
        let name = part.trim().split('=').next().unwrap_or_default();
        name.eq_ignore_ascii_case("no-store") || name.eq_ignore_ascii_case("private")
    })
}

/// Writes a file by replacing it, so a reader never sees half an entry.
fn atomic_write(path: &Path, raw: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, raw)?;
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn fixed(at: DateTime<Utc>) -> Clock {
        Arc::new(move || at)
    }

    fn entry_at(key: &str, at: DateTime<Utc>) -> Entry {
        Entry {
            version: ENTRY_VERSION,
            key: key.to_owned(),
            etag: Some("\"abc\"".to_owned()),
            last_modified: None,
            fetched_at: at.to_rfc3339(),
            body: serde_json::json!({"packages": [], "limit": 24, "offset": 0}),
        }
    }

    #[test]
    fn a_key_is_the_digest_of_host_path_and_encoded_query() {
        let dir = tempfile::tempdir().expect("scratch");
        let cache = DiskCache::new(dir.path(), fixed(Utc::now()));
        let one = cache.key("crash.reasonix.io", "/v1/packages", "kind=skill&limit=24");
        let same = cache.key("crash.reasonix.io", "/v1/packages", "kind=skill&limit=24");
        let other = cache.key("crash.reasonix.io", "/v1/packages", "kind=theme&limit=24");
        assert_eq!(one, same);
        assert_ne!(one, other);
        assert_eq!(one.len(), 64);
        assert!(cache.file(&one).ends_with(format!("{one}.json")));
    }

    #[test]
    fn a_stored_answer_round_trips_and_a_foreign_file_is_not_read() {
        let dir = tempfile::tempdir().expect("scratch");
        let now = Utc::now();
        let cache = DiskCache::new(dir.path(), fixed(now));
        let key = cache.key("h", "/p", "");
        cache.store(
            &key,
            Some("\"v1\""),
            Some("Wed, 21 Oct 2026 07:28:00 GMT"),
            serde_json::json!({"ok": true}),
        );
        let held = cache.load(&key).expect("the answer is readable again");
        assert_eq!(held.etag.as_deref(), Some("\"v1\""));
        assert_eq!(held.body["ok"], Value::Bool(true));
        assert!(
            cache.fresh(&held),
            "a copy written now is inside the window"
        );

        let foreign = dir.path().join("market").join("index.json");
        std::fs::write(&foreign, b"{}").expect("fixture");
        assert!(
            !is_cache_file(&foreign),
            "a name that is not a digest is not this cache's to trim"
        );
        let upper = dir
            .path()
            .join("market")
            .join(format!("{}.json", "a".to_uppercase().repeat(64)));
        assert!(
            !is_cache_file(&upper),
            "a digest written in capitals is not the lowercase name this cache writes"
        );
    }

    #[test]
    fn an_entry_storing_another_key_is_refused() {
        let dir = tempfile::tempdir().expect("scratch");
        let cache = DiskCache::new(dir.path(), fixed(Utc::now()));
        let key = cache.key("h", "/p", "");
        let mut forged = entry_at(&key, Utc::now());
        forged.key = "0".repeat(64);
        std::fs::create_dir_all(dir.path().join("market")).expect("dir");
        std::fs::write(cache.file(&key), serde_json::to_vec(&forged).expect("json"))
            .expect("write");
        assert!(
            cache.load(&key).is_none(),
            "the key must match its own file"
        );
    }

    #[test]
    fn the_fresh_window_and_the_age_window_are_both_the_stored_copy_own_clock() {
        let dir = tempfile::tempdir().expect("scratch");
        let written = Utc::now() - chrono::Duration::seconds(30);
        let cache = DiskCache::new(dir.path(), fixed(written));
        let key = cache.key("h", "/p", "");
        cache.store(&key, None, None, serde_json::json!({"a": 1}));
        let later = written + chrono::Duration::seconds(90);
        let moved = DiskCache::new(dir.path(), fixed(later));
        let held = moved.load(&key).expect("still inside the age window");
        assert!(
            !moved.fresh(&held),
            "90 seconds on is outside the fresh window"
        );

        let ancient = later + chrono::Duration::seconds(MAX_AGE_SECONDS + 60);
        let expired = DiskCache::new(dir.path(), fixed(ancient));
        assert!(expired.load(&key).is_none(), "past 7 days the copy is gone");
    }

    #[test]
    fn a_private_or_no_store_answer_is_never_kept() {
        assert!(no_store(Some("no-store")));
        assert!(no_store(Some("max-age=0, private")));
        assert!(no_store(Some("PRIVATE")));
        assert!(!no_store(Some("max-age=60")));
        assert!(!no_store(None));
    }

    #[test]
    fn pruning_drops_the_oldest_entries_first() {
        let dir = tempfile::tempdir().expect("scratch");
        let stamp = Utc::now() - chrono::Duration::seconds(10);
        let cache = DiskCache::new(dir.path(), fixed(stamp));
        std::fs::create_dir_all(dir.path().join("market")).expect("dir");
        for index in 0..=MAX_ENTRIES {
            let key = format!("{index:0>64}");
            std::fs::write(
                cache.file(&key),
                serde_json::to_vec(&entry_at(&key, stamp)).expect("json"),
            )
            .expect("entry");
        }
        let fresh = cache.key("h", "/p", "");
        cache.store(&fresh, None, None, serde_json::json!({"packages": []}));
        let left: Vec<_> = std::fs::read_dir(dir.path().join("market"))
            .expect("dir")
            .flatten()
            .filter(|entry| is_cache_file(&entry.path()))
            .collect();
        assert_eq!(
            left.len(),
            MAX_ENTRIES,
            "the newest entry is kept over the oldest"
        );
        assert!(
            !cache.file(&format!("{:0>64}", 0)).exists(),
            "the oldest stored answer is the one trimmed"
        );
    }
}
