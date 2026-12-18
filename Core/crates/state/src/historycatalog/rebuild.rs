//! Rebuilding the projection, and the counts a diagnostic reads back.

use std::sync::Mutex;

use rusqlite::Connection;

use super::{Catalog, Options, Root, lock, schema};
use crate::projectiondb::{self, OpenOptions, ProjectionError, Recorded};

/// The numbers `Status` publishes, read in one place so a diagnostic and a
/// reindex cannot disagree about what the catalog recorded.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StatusCounts {
    pub indexed: i64,
    pub total: i64,
    pub pending: i64,
    pub failed: i64,
}

pub fn read_status_counts(conn: &Mutex<Connection>) -> Result<StatusCounts, ProjectionError> {
    let guard = lock(conn);
    status_counts(&guard)
}

pub fn status_counts(conn: &Connection) -> Result<StatusCounts, ProjectionError> {
    let indexed = conn.query_row(
        "SELECT COUNT(*) FROM history_sources WHERE health='ok'",
        [],
        |row| row.get(0),
    )?;
    let total = conn.query_row(
        "SELECT COALESCE(SUM(total),0) FROM history_roots",
        [],
        |row| row.get(0),
    )?;
    let pending = conn.query_row(
        "SELECT COUNT(*) FROM history_roots WHERE state<>'ready'",
        [],
        |row| row.get(0),
    )?;
    let failed = conn.query_row(
        "SELECT COUNT(*) FROM history_sources WHERE health='corrupt'",
        [],
        |row| row.get(0),
    )?;
    Ok(StatusCounts {
        indexed,
        total,
        pending,
        failed,
    })
}

/// The newest schema this build migrates to; a catalog recording a higher one
/// is what the runtime opens as degraded.
pub fn supported_schema() -> i32 {
    projectiondb::supported_version(schema::migrations())
}

/// Opens an existing catalog read-only and reads what it recorded about the
/// sources it could not index.
pub fn inspect(path: &str) -> Result<Recorded, ProjectionError> {
    let conn = projectiondb::open_read_only(path)?;
    let counts = status_counts(&conn)?;
    let mut recorded = Recorded {
        failed: counts.failed,
        pending: counts.pending,
        ..Recorded::default()
    };
    recorded.failures = super::search::failure_page(&conn, 5)?;
    Ok(recorded)
}

/// Replaces only the disposable projection after indexing every supplied
/// authoritative root into a validated sibling database.
pub fn rebuild(options: &Options, roots: &[Root]) -> Result<super::Status, ProjectionError> {
    let mut options = options.clone();
    if options.path.is_empty() {
        options.path = String::new();
    }
    if options.path.trim().is_empty() {
        options.in_memory = true;
    }
    if options.missing_grace_ms <= 0 {
        options.missing_grace_ms = super::DEFAULT_MISSING_GRACE_MS;
    }
    options.on_revision = None;
    if options.in_memory || options.path.trim().is_empty() {
        let catalog = Catalog::open(options)?;
        for root in roots {
            catalog.reconcile_root(root.clone())?;
        }
        return Ok(catalog.status());
    }
    let projection = OpenOptions {
        path: options.path.clone(),
        memory_name: "history-search-rebuild".to_string(),
        migrations: schema::migrations().to_vec(),
        secure_delete: true,
        auto_vacuum: true,
        ..OpenOptions::default()
    };
    projectiondb::rebuild(&projection, |conn| {
        let catalog = Catalog::from_connection(conn, options.clone());
        for root in roots {
            catalog.reconcile_root(root.clone())?;
        }
        catalog.record_tokenizer_version()?;
        Ok(catalog.into_connection())
    })?;
    let published = Catalog::open(options)?;
    Ok(published.status())
}
