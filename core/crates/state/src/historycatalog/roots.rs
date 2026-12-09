//! Root scans: the signature skip, per-scan generations, adoption of live
//! sources and the grace-period sweep of the ones a stat confirmed gone.

use rusqlite::params;
use sha2::{Digest, Sha256};

use super::{Catalog, Root, branch_meta_path, is_visible_session, now_millis};
use crate::projectiondb::ProjectionError;
use crate::store::naming;

pub(crate) struct RootScan {
    pub root: Root,
    pub paths: Vec<String>,
    pub signature: String,
    pub generation: i64,
    pub started: i64,
    pub indexed: i64,
}

impl Catalog {
    /// One deterministic scan: start, index every listed transcript, finish.
    pub fn reconcile_root(&self, root: Root) -> Result<(), ProjectionError> {
        let root = root.normalized();
        let Some(scan) = self.start_root_scan(&root)? else {
            return Ok(());
        };
        let mut indexed = 0;
        for path in &scan.paths {
            self.drain_pending(&root, scan.generation);
            if self.index_path(&root, path, scan.generation, -1).is_ok() {
                indexed += 1;
            }
        }
        let scan = RootScan { indexed, ..scan };
        self.finish_root_scan(scan)
    }

    pub(crate) fn start_root_scan(&self, root: &Root) -> Result<Option<RootScan>, ProjectionError> {
        let entries = match std::fs::read_dir(&root.path) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if !entry.file_type()?.is_file()
                || !naming::is_session_transcript_name(&name)
                || naming::is_subagent_transcript_name(&name)
            {
                continue;
            }
            let path = entry.path().to_string_lossy().to_string();
            if !root.archive && !is_visible_session(&path) {
                continue;
            }
            paths.push(path);
        }
        paths.sort();
        let signature = history_root_signature(&paths);
        let previous = self.with_conn(|conn| {
            let mut statement = conn
                .prepare("SELECT signature,state,indexed,total FROM history_roots WHERE path=?1")?;
            let mut rows = statement.query([&root.path])?;
            let Some(row) = rows.next()? else {
                return Ok(None);
            };
            Ok(Some((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            )))
        })?;
        // A completed, fully healthy directory is skipped: a corrupt, stale or
        // missing source is retry work a size/mtime signature cannot see.
        if let Some((previous_signature, state, indexed, total)) = &previous
            && state == "ready"
            && *previous_signature == signature
            && !signature.is_empty()
            && indexed == total
            && self.root_projection_healthy(&root.path)
        {
            return Ok(None);
        }
        let started = now_millis();
        let total = paths.len() as i64;
        let generation = self.with_conn(|conn| {
            conn.query_row(
                "INSERT INTO history_roots(path,source,scope,workspace_root,signature,scan_generation,state,total)
                 VALUES(?1,?2,?3,?4,?5,1,'scanning',?6)
                 ON CONFLICT(path) DO UPDATE SET source=excluded.source,scope=excluded.scope,
                 workspace_root=excluded.workspace_root,signature=excluded.signature,
                 scan_generation=history_roots.scan_generation+1,state='scanning',error='',total=excluded.total
                 RETURNING scan_generation",
                params![root.path, root.source, root.scope, root.workspace_root, signature, total],
                |row| row.get::<_, i64>(0),
            )
        })?;
        Ok(Some(RootScan {
            root: root.clone(),
            paths,
            signature,
            generation,
            started,
            indexed: 0,
        }))
    }

    /// A row the reader cannot trust is a retry candidate, not a reason to skip
    /// the directory owner.
    fn root_projection_healthy(&self, root_path: &str) -> bool {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM history_sources WHERE root=?1 AND (health<>'ok' OR missing_since<>0)",
                [root_path],
                |row| row.get::<_, i64>(0),
            )
        })
        .map(|unhealthy| unhealthy == 0)
        .unwrap_or(false)
    }

    pub(crate) fn finish_root_scan(&self, scan: RootScan) -> Result<(), ProjectionError> {
        let (live, absent) = self.measure_unseen(&scan.root, scan.generation)?;
        let cutoff = scan.started - self.opts.missing_grace_ms;
        let revision = self.with_conn_mut(|conn| {
            let tx = conn.transaction()?;
            for path in &live {
                tx.execute(
                    "UPDATE history_sources SET seen_generation=?1 WHERE path=?2",
                    params![scan.generation, path],
                )?;
            }
            for path in &absent {
                tx.execute(
                    "UPDATE history_sources SET missing_since=CASE WHEN missing_since=0 THEN ?1 ELSE missing_since END,
                     health='missing' WHERE path=?2",
                    params![scan.started, path],
                )?;
            }
            tx.execute(
                "DELETE FROM history_fts WHERE rowid IN (
                    SELECT d.id FROM history_documents d JOIN history_sources s ON s.path=d.source_path
                    WHERE s.root=?1 AND s.seen_generation<>?2 AND s.missing_since>0 AND s.missing_since<=?3)",
                params![scan.root.path, scan.generation, cutoff],
            )?;
            tx.execute(
                "DELETE FROM history_documents WHERE source_path IN (
                    SELECT path FROM history_sources WHERE root=?1 AND seen_generation<>?2
                    AND missing_since>0 AND missing_since<=?3)",
                params![scan.root.path, scan.generation, cutoff],
            )?;
            tx.execute(
                "DELETE FROM history_sources WHERE root=?1 AND seen_generation<>?2
                 AND missing_since>0 AND missing_since<=?3",
                params![scan.root.path, scan.generation, cutoff],
            )?;
            tx.execute(
                "UPDATE history_roots SET state='ready',signature=?1,indexed=?2,completed_at=?3,scan_cursor=''
                 WHERE path=?4",
                params![scan.signature, scan.indexed, scan.started, scan.root.path],
            )?;
            let revision = super::index::bump(&tx)?;
            tx.commit()?;
            Ok(revision)
        })?;
        let roots = vec![scan.root.path.clone()];
        self.publish(revision, &roots, "reconcile");
        Ok(())
    }

    /// Splits the sources this scan did not read into ones that still name a
    /// transcript and ones whose transcript is confirmed absent. The stat runs
    /// outside the write transaction: a path that cannot be stat'd is not
    /// evidence of absence.
    fn measure_unseen(
        &self,
        root: &Root,
        generation: i64,
    ) -> Result<(Vec<String>, Vec<String>), ProjectionError> {
        let unseen = self.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT path FROM history_sources WHERE root=?1 AND seen_generation<>?2",
            )?;
            let mut rows = statement.query(params![root.path, generation])?;
            let mut paths = Vec::new();
            while let Some(row) = rows.next()? {
                paths.push(row.get::<_, String>(0)?);
            }
            Ok(paths)
        })?;
        let mut live = Vec::new();
        let mut absent = Vec::new();
        for path in unseen {
            match std::fs::metadata(&path) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => absent.push(path),
                _ => {
                    if !root.archive && !is_visible_session(&path) {
                        continue;
                    }
                    live.push(path);
                }
            }
        }
        Ok((live, absent))
    }

    /// Every path in the directory plus its branch-meta sidecar's stat, so a
    /// renamed or edited session changes the signature the skip reads.
    pub fn signature_of(&self, paths: &[String]) -> String {
        history_root_signature(paths)
    }
}

/// The signature is the directory's listing and each transcript's stat. It is
/// deliberately blind to content: a healthy root short-circuits before any
/// transcript is opened.
pub(crate) fn history_root_signature(paths: &[String]) -> String {
    let mut hash = Sha256::new();
    for path in paths {
        for candidate in [std::path::PathBuf::from(path), branch_meta_path(path)] {
            match std::fs::metadata(&candidate) {
                Ok(meta) => {
                    let modified = meta
                        .modified()
                        .ok()
                        .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|value| value.as_nanos())
                        .unwrap_or_default();
                    hash.update(candidate.to_string_lossy().as_bytes());
                    hash.update([0u8]);
                    hash.update(meta.len().to_string().as_bytes());
                    hash.update([0u8]);
                    hash.update(modified.to_string().as_bytes());
                    hash.update(b"\n");
                }
                Err(_) => {
                    hash.update(candidate.to_string_lossy().as_bytes());
                    hash.update(b"\x00missing\n");
                }
            }
        }
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
