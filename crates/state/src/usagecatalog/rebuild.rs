//! Rebuilding the projection, and the counts a diagnostic reads back.

use std::sync::Mutex;

use rusqlite::Connection;

use super::{Catalog, Options, schema};
use crate::projectiondb::{self, OpenOptions, ProjectionError, Recorded};

/// The numbers `Status` publishes, read in one place so a diagnostic and a
/// reindex cannot disagree about what the catalog recorded.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StatusCounts {
    pub files: i64,
    pub lag_bytes: i64,
    pub corrupt_lines: i64,
}

pub fn read_status_counts(conn: &Mutex<Connection>) -> Result<StatusCounts, ProjectionError> {
    let guard = conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    status_counts(&guard)
}

pub fn status_counts(conn: &Connection) -> Result<StatusCounts, ProjectionError> {
    let (files, lag, corrupt) = conn.query_row(
        "SELECT COUNT(*),COALESCE(SUM(MAX(size-indexed_offset,0)),0),COALESCE(SUM(corrupt_lines),0)
         FROM usage_files",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(StatusCounts {
        files,
        lag_bytes: lag,
        corrupt_lines: corrupt,
    })
}

/// The newest schema this build migrates to; a catalog recording a higher one
/// is what the runtime opens as degraded.
pub fn supported_schema() -> i32 {
    projectiondb::supported_version(schema::migrations())
}

/// Reads what an existing usage catalog recorded about the lines it could not
/// read and the bytes it has not caught up to, without opening it for writing.
pub fn inspect(path: &str) -> Result<Recorded, ProjectionError> {
    let conn = projectiondb::open_read_only(path)?;
    let counts = status_counts(&conn)?;
    Ok(Recorded {
        lag_bytes: counts.lag_bytes,
        corrupt_lines: counts.corrupt_lines,
        ..Recorded::default()
    })
}

/// Replaces only the disposable usage projection after replaying the
/// authoritative daily JSONL directory into a validated sibling database.
pub fn rebuild(options: &Options, stats_dir: &str) -> Result<super::Status, ProjectionError> {
    let mut options = options.clone();
    if options.path.trim().is_empty() {
        options.path = super::default_path(&options.cache_dir);
    }
    if options.path.trim().is_empty() {
        let catalog = Catalog::open(options)?;
        catalog.reconcile_dir(stats_dir)?;
        return Ok(catalog.status());
    }
    let projection = OpenOptions {
        path: options.path.clone(),
        memory_name: "usage-catalog-rebuild".to_string(),
        migrations: schema::migrations().to_vec(),
        ..OpenOptions::default()
    };
    projectiondb::rebuild(&projection, |conn| {
        let catalog = Catalog::from_connection(conn, options.clone());
        catalog.reconcile_dir(stats_dir)?;
        Ok(catalog.into_connection())
    })?;
    let published = Catalog::open(options)?;
    Ok(published.status())
}
