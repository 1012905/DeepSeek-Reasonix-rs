//! Disposable rollup projection of the authoritative daily usage JSONL.
//!
//! The daily stats files stay authoritative: this projection can be deleted
//! and rebuilt from them at any time (docs/contracts/state.md §3).

mod costview;
mod query;
mod rebuild;
mod records;
mod roots;
mod schema;
mod types;

#[cfg(test)]
mod tests;

pub use costview::{
    COST_VIEWS, MODE_ESTIMATE, Priced, REASON_NO_PRICE, cost_incomplete, cost_mode, cost_view,
    unpriced_reason,
};
pub use query::{CostAmount, Rollup};
pub use rebuild::{
    StatusCounts, inspect, read_status_counts, rebuild, status_counts, supported_schema,
};
pub use roots::{absolute_clean, under_root};
pub use types::{AppendReceipt, Entry, RawRecord, entry_from_raw, provider_of};

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::projectiondb::{self, Mode, OpenOptions, ProjectionError, State};

/// The projection file's version. A bump retires the old file rather than
/// migrating it: every column here is replayable from the JSONL.
pub const SCHEMA_VERSION: i32 = 8;
pub const DEFAULT_QUEUE_CAPACITY: usize = 1024;

/// The disposable usage rollup path under the cache directory; empty when the
/// cache is unavailable so the catalog opens in memory.
pub fn default_path(cache_dir: &str) -> String {
    if cache_dir.trim().is_empty() {
        return String::new();
    }
    Path::new(cache_dir)
        .join("usage-catalog")
        .join(format!("v{SCHEMA_VERSION}.sqlite"))
        .to_string_lossy()
        .to_string()
}

/// What the catalog publishes about itself.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: State,
    pub mode: Mode,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub revision: u64,
    pub indexed_files: i64,
    pub lag_bytes: i64,
    pub corrupt_lines: i64,
    pub fallbacks: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_error: String,
}

#[derive(Clone, Default)]
pub struct Options {
    pub path: String,
    /// The cache directory the default path sits under.
    pub cache_dir: String,
    pub in_memory: bool,
    pub queue_capacity: usize,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("path", &self.path)
            .field("cache_dir", &self.cache_dir)
            .field("in_memory", &self.in_memory)
            .field("queue_capacity", &self.queue_capacity)
            .finish()
    }
}

/// The projection of one stats root.
pub struct Catalog {
    conn: Mutex<Connection>,
    status: Mutex<Status>,
    revision: AtomicU64,
    fallback: AtomicU64,
    queue: Mutex<Vec<(AppendReceipt, Entry)>>,
    dirty_files: Mutex<BTreeMap<String, String>>,
    dirty_dirs: Mutex<BTreeSet<String>>,
    queue_capacity: usize,
}

impl Catalog {
    pub fn open(options: Options) -> Result<Self, ProjectionError> {
        let mut options = options;
        if options.path.trim().is_empty() {
            options.path = default_path(&options.cache_dir);
        }
        let in_memory = options.in_memory || options.path.trim().is_empty();
        let path = if in_memory {
            String::new()
        } else {
            options.path.clone()
        };
        if !in_memory {
            retire_older_projections(&path);
        }
        if options.queue_capacity == 0 {
            options.queue_capacity = DEFAULT_QUEUE_CAPACITY;
        }
        let handle = projectiondb::open(&OpenOptions {
            path: path.clone(),
            memory_name: "usage-catalog".to_string(),
            migrations: schema::migrations().to_vec(),
            in_memory,
            require_disk: false,
            ..OpenOptions::default()
        })?;
        let catalog = Self {
            conn: Mutex::new(handle.conn),
            status: Mutex::new(Status {
                state: handle.status.state,
                mode: handle.status.mode,
                path: handle.status.path,
                last_error: handle.status.last_error,
                ..Status::default()
            }),
            revision: AtomicU64::new(0),
            fallback: AtomicU64::new(0),
            queue: Mutex::new(Vec::new()),
            dirty_files: Mutex::new(BTreeMap::new()),
            dirty_dirs: Mutex::new(BTreeSet::new()),
            queue_capacity: options.queue_capacity,
        };
        let revision: u64 = catalog.with_conn(|conn| {
            conn.query_row("SELECT revision FROM usage_state WHERE id=1", [], |row| {
                row.get(0)
            })
        })?;
        catalog.revision.store(revision, Ordering::SeqCst);
        catalog.refresh();
        Ok(catalog)
    }

    /// Wraps an already-open connection (the rebuild's temporary database).
    pub(crate) fn from_connection(conn: Connection, options: Options) -> Self {
        Self {
            conn: Mutex::new(conn),
            status: Mutex::new(Status {
                state: State::Ready,
                mode: Mode::Disk,
                path: options.path.clone(),
                ..Status::default()
            }),
            revision: AtomicU64::new(0),
            fallback: AtomicU64::new(0),
            queue: Mutex::new(Vec::new()),
            dirty_files: Mutex::new(BTreeMap::new()),
            dirty_dirs: Mutex::new(BTreeSet::new()),
            queue_capacity: options.queue_capacity,
        }
    }

    pub(crate) fn into_connection(self) -> Connection {
        self.conn
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T, ProjectionError> {
        let guard = lock(&self.conn);
        Ok(f(&guard)?)
    }

    pub fn with_conn_mut<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, ProjectionError>,
    ) -> Result<T, ProjectionError> {
        let mut guard = lock(&self.conn);
        f(&mut guard)
    }

    pub fn status(&self) -> Status {
        let mut status = lock(&self.status).clone();
        status.fallbacks = self.fallback.load(Ordering::SeqCst);
        status
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// Counts the times a caller fell back to the authoritative JSONL.
    pub fn note_fallback(&self) {
        self.fallback.fetch_add(1, Ordering::SeqCst);
        lock(&self.status).fallbacks = self.fallback.load(Ordering::SeqCst);
    }

    fn publish(&self, revision: u64) {
        self.revision.store(revision, Ordering::SeqCst);
        self.refresh();
    }

    fn refresh(&self) {
        let counts = read_status_counts(&self.conn).unwrap_or_default();
        let mut status = lock(&self.status);
        status.revision = self.revision();
        status.indexed_files = counts.files;
        status.lag_bytes = counts.lag_bytes;
        status.corrupt_lines = counts.corrupt_lines;
        status.fallbacks = self.fallback.load(Ordering::SeqCst);
    }

    /// Queues a receipt for a line that was appended to a daily file. A full
    /// queue records the file as dirty instead, so the next pass replays it.
    pub fn enqueue(&self, receipt: AppendReceipt, entry: Entry) -> bool {
        let mut queue = lock(&self.queue);
        if queue.len() >= self.queue_capacity {
            drop(queue);
            self.mark_dirty_file(&receipt.path, &receipt.day);
            return false;
        }
        queue.push((receipt, entry));
        true
    }

    /// Asks for a directory to be replayed on the next flush.
    pub fn request_reconcile_dir(&self, dir: &str) {
        if dir.trim().is_empty() {
            return;
        }
        lock(&self.dirty_dirs).insert(clean_path(dir));
    }

    fn mark_dirty_file(&self, path: &str, day: &str) {
        lock(&self.dirty_files).insert(clean_path(path), day.to_string());
    }

    fn take_dirty_file(&self) -> Option<(String, String)> {
        let mut files = lock(&self.dirty_files);
        let first = files
            .iter()
            .next()
            .map(|(path, day)| (path.clone(), day.clone()));
        if let Some((path, _)) = &first {
            files.remove(path);
        }
        first
    }

    fn take_dirty_dir(&self) -> Option<String> {
        let mut dirs = lock(&self.dirty_dirs);
        let first = dirs.iter().next().cloned();
        if let Some(dir) = &first {
            dirs.remove(dir);
        }
        first
    }

    /// Drains the queued receipts and the files and directories that owe a
    /// replay. The reference applies these on a worker goroutine; this port
    /// keeps the same order and drains synchronously, so a caller never
    /// observes a half-applied batch.
    pub fn flush(&self) -> Result<(), ProjectionError> {
        while let Some((path, day)) = self.take_dirty_file() {
            self.reconcile_file(&path, &day)?;
        }
        while let Some(dir) = self.take_dirty_dir() {
            self.reconcile_dir(&dir)?;
        }
        let items = {
            let mut queue = lock(&self.queue);
            std::mem::take(&mut *queue)
        };
        for (receipt, entry) in &items {
            self.apply_receipt(receipt, entry)?;
        }
        Ok(())
    }

    /// Stores one receipt. A record already at that offset with the same hash
    /// is a replay and changes nothing; a different hash means the file moved
    /// under the projection, so the file is replayed instead.
    pub fn apply_receipt(
        &self,
        receipt: &AppendReceipt,
        entry: &Entry,
    ) -> Result<(), ProjectionError> {
        enum Outcome {
            Existing(String),
            Applied(u64),
        }
        let end = receipt.offset + receipt.length as i64;
        let mtime = modified_nanos(&receipt.path);
        let outcome = self.with_conn_mut(|conn| {
            let tx = conn.transaction()?;
            let existing: Option<String> = {
                let mut statement = tx.prepare(
                    "SELECT line_hash FROM usage_records WHERE file_path=?1 AND byte_offset=?2",
                )?;
                let mut rows = statement.query(params![receipt.path, receipt.offset])?;
                match rows.next()? {
                    Some(row) => Some(row.get(0)?),
                    None => None,
                }
            };
            if let Some(hash) = existing {
                tx.rollback()?;
                return Ok(Outcome::Existing(hash));
            }
            records::insert_record(&tx, receipt, entry)?;
            records::project_record(&tx, entry)?;
            // The frontier only advances when this receipt continues the file
            // it belongs to; a receipt from elsewhere leaves the row pending.
            tx.execute(
                "INSERT INTO usage_files(path,day,size,mtime_ns,indexed_offset,state,completed_at)
                 VALUES(?1,?2,?3,?4,?5,'ready',?6)
                 ON CONFLICT(path) DO UPDATE SET day=excluded.day,size=MAX(usage_files.size,excluded.size),
                 mtime_ns=CASE WHEN usage_files.indexed_offset=?7 THEN excluded.mtime_ns ELSE usage_files.mtime_ns END,
                 indexed_offset=CASE WHEN usage_files.indexed_offset=?8 THEN excluded.indexed_offset ELSE usage_files.indexed_offset END,
                 state=CASE WHEN usage_files.indexed_offset=?9 THEN 'ready' ELSE 'pending' END,completed_at=excluded.completed_at",
                params![
                    receipt.path,
                    receipt.day,
                    end,
                    mtime,
                    end,
                    now_millis(),
                    receipt.offset,
                    receipt.offset,
                    receipt.offset,
                ],
            )?;
            let revision = records::bump(&tx)?;
            tx.commit()?;
            Ok(Outcome::Applied(revision))
        })?;
        match outcome {
            Outcome::Existing(hash) => {
                if hash != receipt.line_hash {
                    return self.reconcile_file(&receipt.path, &receipt.day);
                }
                Ok(())
            }
            Outcome::Applied(revision) => {
                self.publish(revision);
                Ok(())
            }
        }
    }

    /// Whether the projection holds the whole of every named day. A day file
    /// that vanished after it was indexed is not complete: the rows left for
    /// it are stale, so the caller falls back to the authoritative JSONL. A
    /// day never indexed reads as an empty, complete day.
    pub fn ready(&self, dir: &str, days: &[String]) -> bool {
        for day in days {
            let path = Path::new(dir).join(format!("{day}.jsonl"));
            let path = path.to_string_lossy().to_string();
            let meta = match fs::metadata(&path) {
                Ok(meta) => meta,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    let indexed = self
                        .with_conn(|conn| {
                            conn.query_row(
                                "SELECT COUNT(*) FROM usage_files WHERE path=?1",
                                [&path],
                                |row| row.get::<_, i64>(0),
                            )
                        })
                        .unwrap_or(-1);
                    if indexed != 0 {
                        return false;
                    }
                    continue;
                }
                Err(_) => return false,
            };
            let row = self
                .with_conn(|conn| {
                    conn.query_row(
                        "SELECT size,indexed_offset,state,mtime_ns FROM usage_files WHERE path=?1",
                        [&path],
                        |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                row.get::<_, i64>(1)?,
                                row.get::<_, String>(2)?,
                                row.get::<_, i64>(3)?,
                            ))
                        },
                    )
                })
                .ok();
            let Some((size, offset, state, mtime)) = row else {
                return false;
            };
            // Same-size in-place rewrites must invalidate Ready so callers fall
            // back to authoritative JSONL until the catalog rescan catches up.
            if state != "ready"
                || size != meta.len() as i64
                || offset != meta.len() as i64
                || mtime != mtime_nanos(&meta)
            {
                return false;
            }
        }
        true
    }
}

/// Deletes the versions this build no longer opens. A bump replaces the file
/// rather than migrating it, so without this every bump leaves another
/// multi-megabyte orphan in the cache directory forever.
pub fn retire_older_projections(current: &str) {
    let dir = Path::new(current).parent().unwrap_or(Path::new("."));
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let keep = Path::new(current)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if entry.path().is_dir() || !name.starts_with('v') || !name.contains(".sqlite") {
            continue;
        }
        // The -wal and -shm siblings go with their database.
        if name == keep || name.starts_with(&format!("{keep}-")) {
            continue;
        }
        let _ = fs::remove_file(entry.path());
    }
}

fn clean_path(path: &str) -> String {
    Path::new(path.trim()).to_string_lossy().to_string()
}

pub(crate) fn now_millis() -> i64 {
    projectiondb::unix_millis()
}

fn modified_nanos(path: &str) -> i64 {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|value| value.as_nanos() as i64)
        .unwrap_or_default()
}

fn mtime_nanos(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|value| value.as_nanos() as i64)
        .unwrap_or_default()
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
