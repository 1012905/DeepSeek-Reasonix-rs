//! One source's indexing pass: fingerprint skip, append fast path, full
//! reindex, and the two failure paths that must not certify an empty result.

use std::path::Path;

use rusqlite::params;

use super::documents::{document_digest, documents};
use super::{Root, branch_meta_path, file_fingerprint, is_visible_session, modified_millis};
use crate::projectiondb::ProjectionError;

/// What the projection stored for one source, as the skip and append
/// decisions read it.
pub(crate) struct SourceRow {
    pub content_fingerprint: String,
    pub meta_fingerprint: String,
    pub content_digest: String,
    pub health: String,
    pub seen_generation: i64,
    pub content_revision: i64,
    pub indexed_message_count: i64,
}

impl super::Catalog {
    pub(crate) fn source_row(&self, path: &str) -> Result<Option<SourceRow>, ProjectionError> {
        self.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT content_fingerprint,meta_fingerprint,content_digest,health,seen_generation,
                 content_revision,indexed_message_count FROM history_sources WHERE path=?1",
            )?;
            let mut rows = statement.query([path])?;
            let Some(row) = rows.next()? else {
                return Ok(None);
            };
            Ok(Some(SourceRow {
                content_fingerprint: row.get(0)?,
                meta_fingerprint: row.get(1)?,
                content_digest: row.get(2)?,
                health: row.get(3)?,
                seen_generation: row.get(4)?,
                content_revision: row.get(5)?,
                indexed_message_count: row.get(6)?,
            }))
        })
    }

    /// Indexes one transcript. A source it cannot read is recorded as corrupt,
    /// never left looking indexed, and a session the catalog may not show is
    /// purged rather than skipped.
    pub fn index_path(
        &self,
        root: &Root,
        path: &str,
        generation: i64,
        append_from: i64,
    ) -> Result<(), ProjectionError> {
        if !root.archive && !is_visible_session(path) {
            return self.purge(path);
        }
        let content_fingerprint = file_fingerprint(Path::new(path));
        let meta_fingerprint = file_fingerprint(&branch_meta_path(path));
        let identity =
            crate::sessionstore::display_index::scan_session_display_index(Path::new(path));
        let (mut digest, revision, known) = match identity {
            Ok(index) => (
                index.content_digest.clone(),
                index.revision,
                index.revision_known && !index.content_digest.is_empty(),
            ),
            Err(_) => (String::new(), 0, false),
        };
        let old = self.source_row(path)?;
        if let Some(old) = &old {
            if source_projection_unchanged(
                &old.health,
                &old.content_fingerprint,
                &content_fingerprint,
                &old.meta_fingerprint,
                &meta_fingerprint,
                &old.content_digest,
                &digest,
            ) {
                if generation != 0 && old.seen_generation != generation {
                    self.with_conn(|conn| {
                        conn.execute(
                            "UPDATE history_sources SET seen_generation=?1,missing_since=0,health='ok' WHERE path=?2",
                            params![generation, path],
                        )
                    })?;
                }
                return Ok(());
            }
            if known
                && append_from >= 0
                && self.try_append_path(
                    root,
                    path,
                    generation,
                    append_from,
                    old.indexed_message_count,
                    old.content_revision,
                    revision,
                    &digest,
                    &content_fingerprint,
                    &meta_fingerprint,
                )?
            {
                return Ok(());
            }
        }
        let messages = match crate::sessionstore::session::load_session_messages(Path::new(path)) {
            Ok((messages, _, _)) => messages,
            Err(err) => {
                return Err(self.source_read_error(
                    root,
                    path,
                    generation,
                    &content_fingerprint,
                    &meta_fingerprint,
                    &err.to_string(),
                ));
            }
        };
        let docs = documents(&messages);
        if digest.is_empty() {
            digest = document_digest(&docs);
        }
        let meta = crate::sessionstore::branch::load_branch_meta(Path::new(path))
            .ok()
            .flatten();
        let (custom_title, topic_id, topic_title, preview, created_at) = match meta {
            Some(meta) => (
                meta.custom_title,
                meta.topic_id,
                meta.topic_title,
                String::new(),
                meta.created_at.get().timestamp_millis(),
            ),
            None => (
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0,
            ),
        };
        let last_activity = modified_millis(Path::new(path));
        let message_count = messages.len() as i64;
        // Hide stale terms as soon as the authoritative fingerprint changes;
        // the rows stay available for retry until the transaction replaces them.
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE history_sources SET health='stale',last_error='' WHERE path=?1",
                [path],
            )
        })?;
        let revision = self.with_conn_mut(|conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM history_fts WHERE rowid IN (SELECT id FROM history_documents WHERE source_path=?1)",
                [path],
            )?;
            tx.execute("DELETE FROM history_documents WHERE source_path=?1", [path])?;
            tx.execute(
                "INSERT INTO history_sources(path,root,source,scope,workspace_root,content_revision,content_digest,
                 content_fingerprint,meta_fingerprint,message_count,indexed_message_count,custom_title,topic_id,
                 topic_title,preview,created_at,last_activity_at,health,missing_since,seen_generation,last_error)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,'ok',0,?18,'')
                 ON CONFLICT(path) DO UPDATE SET root=excluded.root,source=excluded.source,scope=excluded.scope,
                 workspace_root=excluded.workspace_root,content_revision=excluded.content_revision,
                 content_digest=excluded.content_digest,content_fingerprint=excluded.content_fingerprint,
                 meta_fingerprint=excluded.meta_fingerprint,message_count=excluded.message_count,
                 indexed_message_count=excluded.indexed_message_count,custom_title=excluded.custom_title,
                 topic_id=excluded.topic_id,topic_title=excluded.topic_title,preview=excluded.preview,
                 created_at=excluded.created_at,last_activity_at=excluded.last_activity_at,health='ok',
                 missing_since=0,seen_generation=excluded.seen_generation,last_error=''",
                params![
                    path,
                    root.path,
                    root.source,
                    root.scope,
                    root.workspace_root,
                    revision,
                    digest,
                    content_fingerprint,
                    meta_fingerprint,
                    message_count,
                    message_count,
                    custom_title,
                    topic_id,
                    topic_title,
                    preview,
                    created_at,
                    last_activity,
                    generation
                ],
            )?;
            for doc in &docs {
                insert_document(&tx, path, 0, doc)?;
            }
            let revision = bump(&tx)?;
            tx.commit()?;
            Ok(revision)
        })?;
        let roots = vec![root.path.clone()];
        self.publish(revision, &roots, "source-indexed");
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_append_path(
        &self,
        root: &Root,
        path: &str,
        generation: i64,
        append_from: i64,
        old_message_count: i64,
        old_revision: i64,
        revision: i64,
        digest: &str,
        content_fingerprint: &str,
        meta_fingerprint: &str,
    ) -> Result<bool, ProjectionError> {
        if append_from != old_message_count || revision != old_revision + 1 {
            return Ok(false);
        }
        let Ok(index) =
            crate::sessionstore::display_index::scan_session_display_index(Path::new(path))
        else {
            return Ok(false);
        };
        if !index.revision_known
            || index.revision != revision
            || index.content_digest != digest
            || index.message_count < append_from
        {
            return Ok(false);
        }
        let Ok((messages, _, _)) =
            crate::sessionstore::session::load_session_messages(Path::new(path))
        else {
            return Ok(false);
        };
        if messages.len() as i64 != index.message_count {
            return Ok(false);
        }
        let tail = &messages[append_from as usize..];
        let docs = documents(tail);
        let meta = crate::sessionstore::branch::load_branch_meta(Path::new(path))
            .ok()
            .flatten();
        let (custom_title, topic_id, topic_title) = match meta {
            Some(meta) => (meta.custom_title, meta.topic_id, meta.topic_title),
            None => (String::new(), String::new(), String::new()),
        };
        let last_activity = modified_millis(Path::new(path));
        let appended = self.with_conn_mut(|conn| {
            let tx = conn.transaction()?;
            let updated = tx.execute(
                "UPDATE history_sources SET root=?1,source=?2,scope=?3,workspace_root=?4,content_revision=?5,
                 content_digest=?6,content_fingerprint=?7,meta_fingerprint=?8,message_count=?9,
                 indexed_message_count=?10,custom_title=?11,topic_id=?12,topic_title=?13,last_activity_at=?14,
                 health='ok',missing_since=0,seen_generation=CASE WHEN ?15>0 THEN ?15 ELSE seen_generation END,
                 last_error='' WHERE path=?16 AND content_revision=?17 AND indexed_message_count=?18",
                params![
                    root.path,
                    root.source,
                    root.scope,
                    root.workspace_root,
                    revision,
                    digest,
                    content_fingerprint,
                    meta_fingerprint,
                    index.message_count,
                    index.message_count,
                    custom_title,
                    topic_id,
                    topic_title,
                    last_activity,
                    generation,
                    path,
                    old_revision,
                    old_message_count
                ],
            )?;
            if updated != 1 {
                tx.rollback()?;
                return Ok(None);
            }
            for doc in &docs {
                insert_document(&tx, path, append_from, doc)?;
            }
            let revision = bump(&tx)?;
            tx.commit()?;
            Ok(Some(revision))
        })?;
        let Some(revision) = appended else {
            return Ok(false);
        };
        let roots = vec![root.path.clone()];
        self.publish(revision, &roots, "source-appended");
        Ok(true)
    }

    /// Marks a source the reader could not open as corrupt and queues it for
    /// reconciliation: an unreadable transcript cannot serve a hit, so leaving
    /// `health='ok'` would let Indexed == Total certify an empty result.
    pub fn record_read_failure(&self, path: &str, cause: &str) -> bool {
        if path.trim().is_empty() {
            return false;
        }
        let path = super::clean_path(path);
        let updated = self.with_conn_mut(|conn| {
            let tx = conn.transaction()?;
            let updated = tx.execute(
                "UPDATE history_sources SET health='corrupt',last_error=?1 WHERE path=?2 AND health='ok'",
                params![cause, path],
            )?;
            if updated != 1 {
                tx.rollback()?;
                return Ok(None);
            }
            let revision = bump(&tx)?;
            tx.commit()?;
            Ok(Some(revision))
        });
        match updated {
            Ok(Some(revision)) => {
                self.publish(revision, &[], "source-unreadable");
                self.enqueue_existing(&path)
            }
            _ => false,
        }
    }

    /// Drops a source's terms, documents and row. `Purge` also truncates the
    /// WAL and vacuums a page window, so a removed session gives its space back.
    pub fn purge(&self, path: &str) -> Result<(), ProjectionError> {
        let revision = self.with_conn_mut(|conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM history_fts WHERE rowid IN (SELECT id FROM history_documents WHERE source_path=?1)",
                [path],
            )?;
            tx.execute("DELETE FROM history_sources WHERE path=?1", [path])?;
            let revision = bump(&tx)?;
            tx.commit()?;
            Ok(revision)
        })?;
        let _ = self.with_conn(|conn| conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"));
        let _ = self.with_conn(|conn| conn.execute_batch("PRAGMA incremental_vacuum(64)"));
        self.publish(revision, &[], "purge");
        Ok(())
    }

    fn source_read_error(
        &self,
        root: &Root,
        path: &str,
        generation: i64,
        content_fingerprint: &str,
        meta_fingerprint: &str,
        cause: &str,
    ) -> ProjectionError {
        let result = self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO history_sources(path,root,source,scope,workspace_root,content_fingerprint,
                 meta_fingerprint,health,last_error,seen_generation) VALUES(?1,?2,?3,?4,?5,?6,?7,'corrupt',?8,?9)
                 ON CONFLICT(path) DO UPDATE SET health='corrupt',last_error=excluded.last_error,
                 content_fingerprint=excluded.content_fingerprint,meta_fingerprint=excluded.meta_fingerprint,
                 seen_generation=excluded.seen_generation",
                params![
                    path,
                    root.path,
                    root.source,
                    root.scope,
                    root.workspace_root,
                    content_fingerprint,
                    meta_fingerprint,
                    cause,
                    generation
                ],
            )
        });
        if let Err(err) = result {
            self.set_error(&err);
            return err;
        }
        let err = ProjectionError::message(cause);
        self.set_error(&err);
        err
    }
}

/// Whether the stored projection can be trusted without reading the transcript
/// again. A non-ok health means the last read failed or never completed, so
/// equal size/mtime cannot license a skip.
#[allow(clippy::too_many_arguments)]
pub(crate) fn source_projection_unchanged(
    old_health: &str,
    old_content: &str,
    content: &str,
    old_meta: &str,
    meta: &str,
    old_digest: &str,
    digest: &str,
) -> bool {
    old_health == "ok"
        && old_content == content
        && old_meta == meta
        && (digest.is_empty() || digest == old_digest)
}

pub(crate) fn insert_document(
    tx: &rusqlite::Transaction<'_>,
    path: &str,
    message_offset: i64,
    doc: &super::IndexedDocument,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO history_documents(source_path,message_index,part_index,role,kind,tool_name,token_count)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            path,
            message_offset + doc.message,
            doc.part,
            doc.role,
            doc.kind,
            doc.tool,
            doc.count
        ],
    )?;
    let row_id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO history_fts(rowid,terms) VALUES(?1,?2)",
        params![row_id, doc.terms],
    )?;
    Ok(())
}

pub(crate) fn bump(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<u64> {
    tx.execute(
        "UPDATE history_state SET revision=revision+1 WHERE id=1",
        [],
    )?;
    tx.query_row("SELECT revision FROM history_state WHERE id=1", [], |row| {
        row.get(0)
    })
}
