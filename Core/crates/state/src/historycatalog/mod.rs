//! Disposable FTS projection of saved session history.
//!
//! Session JSONL, event log and `.meta` sidecars stay authoritative: the
//! projection can be deleted and rebuilt from them at any time
//! (docs/contracts/state.md §2).

mod documents;
mod index;
mod pipeline;
mod rebuild;
mod roots;
mod schema;
mod search;

#[cfg(test)]
mod tests;

pub use documents::{IndexedDocument, document_digest, documents};
pub use rebuild::{
    StatusCounts, inspect, read_status_counts, rebuild, status_counts, supported_schema,
};
pub use search::{
    MAX_SNIPPET, SearchCursor, SearchRequest, SearchResult, catalog_path_within, session_snippet,
};

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::projectiondb::{self, Mode, OpenOptions, ProjectionError, State};

pub const SCHEMA_VERSION: i32 = 1;
/// 4: user turns are indexed without the host's prepended or appended blocks.
pub const TOKENIZER_VERSION: i64 = 4;
pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;
pub const DEFAULT_MISSING_GRACE_MS: i64 = 30_000;
pub const DEFAULT_RECONCILE_INTERVAL_MS: i64 = 5 * 60 * 1000;
pub const DEFAULT_QUEUE_CAPACITY: usize = 1024;

/// The disposable FTS path under the cache directory; empty when the cache is
/// unavailable so the catalog opens in memory.
pub fn default_path(cache_dir: &str) -> String {
    if cache_dir.trim().is_empty() {
        return String::new();
    }
    Path::new(cache_dir)
        .join("history-search")
        .join("v1.sqlite")
        .to_string_lossy()
        .to_string()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: State,
    pub mode: Mode,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub revision: u64,
    pub indexed: i64,
    pub total: i64,
    pub pending: i64,
    pub failed: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub quarantined_path: String,
}

impl Status {
    /// The nil-catalog answer: a caller holding no catalog still reports why.
    pub fn unavailable() -> Self {
        Self {
            state: State::Degraded,
            mode: Mode::Memory,
            last_error: "history catalog unavailable".to_string(),
            ..Self::default()
        }
    }
}

pub type RevisionHook = Arc<dyn Fn(&Status, &[String], &str) + Send + Sync>;

#[derive(Clone, Default)]
pub struct Options {
    pub path: String,
    pub in_memory: bool,
    pub queue_capacity: usize,
    pub missing_grace_ms: i64,
    pub reconcile_interval_ms: i64,
    pub on_revision: Option<RevisionHook>,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("path", &self.path)
            .field("in_memory", &self.in_memory)
            .field("queue_capacity", &self.queue_capacity)
            .field("missing_grace_ms", &self.missing_grace_ms)
            .field("reconcile_interval_ms", &self.reconcile_interval_ms)
            .finish()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Root {
    pub path: String,
    pub source: String,
    pub scope: String,
    pub workspace_root: String,
    pub subagents: bool,
    pub archive: bool,
}

impl Root {
    /// A root outside a project workspace is global and names no workspace.
    pub fn normalized(mut self) -> Self {
        self.path = clean_path(&self.path);
        if self.scope != "project" {
            self.scope = "global".to_string();
            self.workspace_root.clear();
        }
        self
    }
}

pub fn clean_path(path: &str) -> String {
    Path::new(path.trim()).to_string_lossy().to_string()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub row_id: i64,
    pub session_path: String,
    pub root: String,
    pub source: String,
    pub scope: String,
    pub workspace_root: String,
    pub content_digest: String,
    pub message_index: i64,
    pub part_index: i64,
    pub role: String,
    pub kind: String,
    pub tool_name: String,
    pub rank: f64,
    pub score: f64,
    pub session_title: String,
    pub topic_title: String,
    pub last_activity_at: i64,
}

#[derive(Clone, Debug)]
struct QueuedPath {
    root: Root,
    append_from: i64,
}

/// Path-coalescing queue: a path queued twice is one entry whose append
/// position is the earliest one, and an enqueue that rewrites wins.
#[derive(Default)]
struct PendingQueue {
    order: Vec<String>,
    entries: BTreeMap<String, QueuedPath>,
}

pub struct Catalog {
    conn: Mutex<Connection>,
    opts: Options,
    status: Mutex<Status>,
    revision: AtomicU64,
    queue: Mutex<PendingQueue>,
    roots: Mutex<BTreeMap<String, Root>>,
    dirty_roots: Mutex<BTreeSet<String>>,
}

impl Catalog {
    pub fn open(options: Options) -> Result<Self, ProjectionError> {
        let mut options = options;
        if options.path.is_empty() {
            options.path = String::new();
        }
        if options.path.trim().is_empty() {
            options.in_memory = true;
        }
        if options.queue_capacity == 0 {
            options.queue_capacity = DEFAULT_QUEUE_CAPACITY;
        }
        if options.missing_grace_ms <= 0 {
            options.missing_grace_ms = DEFAULT_MISSING_GRACE_MS;
        }
        if options.reconcile_interval_ms <= 0 {
            options.reconcile_interval_ms = DEFAULT_RECONCILE_INTERVAL_MS;
        }
        let handle = projectiondb::open(&OpenOptions {
            path: options.path.clone(),
            memory_name: "history-search".to_string(),
            migrations: schema::migrations().to_vec(),
            in_memory: options.in_memory,
            require_disk: false,
            secure_delete: true,
            auto_vacuum: true,
        })?;
        let catalog = Self {
            conn: Mutex::new(handle.conn),
            status: Mutex::new(Status {
                state: handle.status.state,
                mode: handle.status.mode,
                path: handle.status.path,
                last_error: handle.status.last_error,
                quarantined_path: handle.status.quarantined_path,
                ..Status::default()
            }),
            opts: options,
            revision: AtomicU64::new(0),
            queue: Mutex::new(PendingQueue::default()),
            roots: Mutex::new(BTreeMap::new()),
            dirty_roots: Mutex::new(BTreeSet::new()),
        };
        catalog.ensure_tokenizer_version()?;
        let revision: u64 = catalog.with_conn(|conn| {
            conn.query_row("SELECT revision FROM history_state WHERE id=1", [], |row| {
                row.get(0)
            })
        })?;
        catalog.revision.store(revision, Ordering::SeqCst);
        catalog.refresh_status();
        Ok(catalog)
    }

    /// Wraps an already-open connection (the rebuild's temporary database).
    /// The tokenizer stamp is the caller's, because a fresh build must index
    /// before the version guard can see it.
    pub(crate) fn from_connection(conn: Connection, options: Options) -> Self {
        Self {
            conn: Mutex::new(conn),
            status: Mutex::new(Status {
                state: State::Ready,
                mode: Mode::Disk,
                path: options.path.clone(),
                ..Status::default()
            }),
            opts: options,
            revision: AtomicU64::new(0),
            queue: Mutex::new(PendingQueue::default()),
            roots: Mutex::new(BTreeMap::new()),
            dirty_roots: Mutex::new(BTreeSet::new()),
        }
    }

    pub(crate) fn into_connection(self) -> Connection {
        self.conn
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn options(&self) -> &Options {
        &self.opts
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
        lock(&self.status).clone()
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    fn publish(&self, revision: u64, roots: &[String], reason: &str) {
        self.revision.store(revision, Ordering::SeqCst);
        self.refresh_status();
        if let Some(hook) = &self.opts.on_revision {
            hook(&self.status(), roots, reason);
        }
    }

    fn refresh_status(&self) {
        let counts = self.status_counts();
        let mut status = lock(&self.status);
        status.revision = self.revision();
        status.indexed = counts.indexed;
        status.total = counts.total;
        status.pending = counts.pending;
        status.failed = counts.failed;
    }

    fn status_counts(&self) -> StatusCounts {
        read_status_counts(&self.conn).unwrap_or_default()
    }

    fn set_error(&self, err: &ProjectionError) {
        let mut status = lock(&self.status);
        status.last_error = err.to_string();
        status.failed += 1;
    }

    /// Stamps the projection with the tokenizer that built it.
    pub fn record_tokenizer_version(&self) -> Result<(), ProjectionError> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE history_state SET tokenizer_version=?1 WHERE id=1",
                [TOKENIZER_VERSION],
            )
        })?;
        Ok(())
    }

    /// A projection built by another tokenizer is wiped, never mixed: every
    /// term list it holds was produced by rules this build does not share.
    fn ensure_tokenizer_version(&self) -> Result<(), ProjectionError> {
        let version: i64 = self.with_conn(|conn| {
            conn.query_row(
                "SELECT tokenizer_version FROM history_state WHERE id=1",
                [],
                |row| row.get(0),
            )
        })?;
        if version == TOKENIZER_VERSION {
            return Ok(());
        }
        self.with_conn_mut(|conn| {
            let tx = conn.transaction()?;
            for statement in [
                "DELETE FROM history_fts",
                "DELETE FROM history_documents",
                "DELETE FROM history_sources",
                "DELETE FROM history_roots",
            ] {
                tx.execute_batch(statement)?;
            }
            tx.execute(
                "UPDATE history_state SET tokenizer_version=?1,revision=revision+1 WHERE id=1",
                [TOKENIZER_VERSION],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    fn mark_all_roots_dirty(&self) {
        let roots = lock(&self.roots);
        let mut dirty = lock(&self.dirty_roots);
        for path in roots.keys() {
            dirty.insert(path.clone());
        }
    }

    /// The periodic rescan: every registered root owes a scan again.
    pub fn mark_roots_dirty(&self) {
        self.mark_all_roots_dirty();
    }

    fn take_dirty_root(&self) -> Option<Root> {
        let mut dirty = lock(&self.dirty_roots);
        let path = dirty.iter().next().cloned()?;
        dirty.remove(&path);
        drop(dirty);
        lock(&self.roots).get(&path).cloned()
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The sidecar a transcript's branch metadata lives in.
pub(crate) fn branch_meta_path(path: &str) -> PathBuf {
    crate::store::naming::session_meta(Path::new(path))
}

pub(crate) fn file_fingerprint(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let modified = meta
                .modified()
                .ok()
                .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|value| value.as_nanos())
                .unwrap_or_default();
            format!("{}:{}", meta.len(), modified)
        }
        Err(_) => String::new(),
    }
}

pub(crate) fn modified_millis(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|value| value.as_millis() as i64)
        .unwrap_or_default()
}

pub(crate) fn now_millis() -> i64 {
    projectiondb::unix_millis()
}

pub(crate) fn is_visible_session(path: &str) -> bool {
    crate::sessionstore::session::is_visible_session(path)
}

/// The diagnostic detail of a failure, without the parts a diagnostic must
/// not print: a source path, its health and the reason it failed.
pub fn failure_detail(failure: &crate::projectiondb::Failure) -> String {
    format!(
        "{}: {} {}",
        failure.path, failure.health, failure.last_error
    )
}
