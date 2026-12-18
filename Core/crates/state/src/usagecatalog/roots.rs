//! The one stats root the projection projects, and the reconciliation that
//! keeps it equal to the authoritative daily files.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::params;
use sha2::{Digest, Sha256};

use super::types::{AppendReceipt, RawRecord, entry_from_raw};
use super::{Catalog, ProjectionError};

impl Catalog {
    /// Indexes `dir`, the projection's one authoritative stats root, and
    /// forgets every indexed file outside it. A relocated root restarts with
    /// the stats directory at a new absolute path; keeping the old one would
    /// sum every shared day twice on every launch.
    pub fn reconcile_dir(&self, dir: &str) -> Result<(), ProjectionError> {
        let dir = dir.trim();
        if dir.is_empty() {
            return Ok(());
        }
        let mut present = Vec::new();
        let mut paths = Vec::new();
        match fs::read_dir(dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry.map_err(ProjectionError::Io)?;
                    let name = entry.file_name().to_string_lossy().to_string();
                    if entry.path().is_dir() || !name.ends_with(".jsonl") {
                        continue;
                    }
                    let path = Path::new(dir).join(&name);
                    present.push(absolute_clean(&path.to_string_lossy()));
                    paths.push((
                        path,
                        name.strip_suffix(".jsonl").unwrap_or(&name).to_string(),
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        // Forgetting comes first: if this pass is interrupted, the days it
        // pruned read as unindexed rather than as complete with the old
        // root's rows still folded in.
        self.forget_outside_root(dir, &present)?;
        for (path, day) in paths {
            self.reconcile_file(&path.to_string_lossy(), &day)?;
        }
        Ok(())
    }

    /// Drops every indexed file that is not one of the current root's present
    /// files, then rederives the days that lost rows. The scan is over
    /// indexed files, not records.
    pub fn forget_outside_root(
        &self,
        root: &str,
        present: &[String],
    ) -> Result<(), ProjectionError> {
        let root_abs = absolute_clean(root);
        let rows = self.with_conn(|conn| {
            let mut statement = conn.prepare("SELECT path,day FROM usage_files")?;
            let mut rows = statement.query([])?;
            let mut found = Vec::new();
            while let Some(row) = rows.next()? {
                found.push((row.get::<_, String>(0)?, row.get::<_, String>(1)?));
            }
            Ok(found)
        })?;
        let mut stale: Vec<(String, String)> = Vec::new();
        let mut days: Vec<String> = Vec::new();
        for (path, day) in rows {
            let clean = absolute_clean(&path);
            if under_root(&root_abs, &clean) && present.iter().any(|entry| entry == &clean) {
                continue;
            }
            stale.push((path, day.clone()));
            if !days.contains(&day) {
                days.push(day);
            }
        }
        if stale.is_empty() {
            return Ok(());
        }
        let revision = self.with_conn_mut(|conn| {
            let tx = conn.transaction()?;
            for (path, _) in &stale {
                tx.execute("DELETE FROM usage_records WHERE file_path=?1", [path])?;
                tx.execute("DELETE FROM usage_files WHERE path=?1", [path])?;
            }
            super::records::rederive_days(&tx, &days)?;
            let revision = super::records::bump(&tx)?;
            tx.commit()?;
            Ok(revision)
        })?;
        self.publish(revision);
        Ok(())
    }

    /// Replays one authoritative file in full: every line it holds becomes a
    /// record, and the days those records were filed under are rederived.
    pub fn reconcile_file(&self, path: &str, day: &str) -> Result<(), ProjectionError> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        let mut parsed: Vec<(AppendReceipt, super::types::Entry)> = Vec::new();
        let mut corrupt: i64 = 0;
        let mut offset: i64 = 0;
        for chunk in bytes.split_inclusive(|byte| *byte == b'\n') {
            let length = chunk.len();
            let trimmed = trim_ascii(chunk);
            if !trimmed.is_empty() {
                match parse_line(trimmed) {
                    Some(raw) => {
                        let mut hash = Sha256::new();
                        hash.update(trimmed);
                        let line_hash = hex(&hash.finalize());
                        parsed.push((
                            AppendReceipt {
                                path: path.to_string(),
                                day: day.to_string(),
                                offset,
                                length,
                                line_hash,
                            },
                            entry_from_raw(day, &raw),
                        ));
                    }
                    None => corrupt += 1,
                }
            }
            offset += length as i64;
        }
        let days = self.record_days(path, day)?;
        let mtime = modified_nanos(path);
        let revision = self.with_conn_mut(|conn| {
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM usage_records WHERE file_path=?1", [path])?;
            for (receipt, entry) in &parsed {
                super::records::insert_record(&tx, receipt, entry)?;
            }
            super::records::rederive_days(&tx, &days)?;
            tx.execute(
                "INSERT INTO usage_files(path,day,size,mtime_ns,indexed_offset,state,error,corrupt_lines,completed_at)
                 VALUES(?1,?2,?3,?4,?5,'ready','',?6,?7) ON CONFLICT(path) DO UPDATE SET day=excluded.day,size=excluded.size,
                 mtime_ns=excluded.mtime_ns,indexed_offset=excluded.indexed_offset,state='ready',error='',
                 corrupt_lines=excluded.corrupt_lines,completed_at=excluded.completed_at",
                params![
                    path,
                    day,
                    offset,
                    mtime,
                    offset,
                    corrupt,
                    super::now_millis(),
                ],
            )?;
            let revision = super::records::bump(&tx)?;
            tx.commit()?;
            Ok(revision)
        })?;
        self.publish(revision);
        Ok(())
    }

    /// Every day the file's records were filed under, plus the day it is being
    /// filed under now: both lose or gain rows in a reindex.
    fn record_days(&self, path: &str, day: &str) -> Result<Vec<String>, ProjectionError> {
        let days = self.with_conn(|conn| {
            let mut statement =
                conn.prepare("SELECT DISTINCT day FROM usage_records WHERE file_path=?1")?;
            let mut rows = statement.query([path])?;
            let mut days = vec![day.to_string()];
            while let Some(row) = rows.next()? {
                let found: String = row.get(0)?;
                if found != day && !days.contains(&found) {
                    days.push(found);
                }
            }
            Ok(days)
        })?;
        Ok(days)
    }
}

/// Parses one authoritative line. A line whose timestamp is not RFC 3339 is
/// a line that cannot be read, exactly like a line that is not JSON.
fn parse_line(line: &[u8]) -> Option<RawRecord> {
    let raw: RawRecord = serde_json::from_slice(line).ok()?;
    if let Some(ts) = &raw.ts
        && chrono::DateTime::parse_from_rfc3339(ts).is_err()
    {
        return None;
    }
    Some(raw)
}

/// Trims the whitespace a line is padded with, keeping its bytes.
fn trim_ascii(line: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = line.len();
    while start < end && line[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && line[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    &line[start..end]
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The form indexed paths are compared in, so a root spelled relative or with
/// a trailing separator still names the same directory.
pub fn absolute_clean(path: &str) -> String {
    let candidate = PathBuf::from(path);
    let joined = if candidate.is_absolute() {
        candidate
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(candidate),
            Err(_) => candidate,
        }
    };
    joined.to_string_lossy().to_string()
}

/// Whether `path` is a file directly or indirectly inside `root`. A gone root
/// has no files under it, which is what makes a vanished stats directory
/// contribute nothing.
pub fn under_root(root: &str, path: &str) -> bool {
    let root = Path::new(root);
    let path = Path::new(path);
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let relative = relative.to_string_lossy();
    !relative.is_empty() && relative != "." && !relative.starts_with("..")
}

fn modified_nanos(path: &str) -> i64 {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|value| value.as_nanos() as i64)
        .unwrap_or_default()
}
