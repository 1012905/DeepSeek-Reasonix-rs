//! The path queue: coalescing, the one-at-a-time drain, and root registration.
//!
//! The reference runs these decisions on a worker goroutine; this port keeps
//! the same decisions and order but drains synchronously, so a caller never
//! observes a partially applied batch (docs/contracts/state.md §6).

use std::path::Path;

use super::{Catalog, QueuedPath, Root, clean_path, lock};
use crate::projectiondb::ProjectionError;

impl Catalog {
    /// Registers a root and records that it owes a scan. The first
    /// registration of a root is pending work even before its scan starts.
    pub fn register_root(&self, root: Root) -> bool {
        if root.path.trim().is_empty() {
            return false;
        }
        let root = root.normalized();
        let already = {
            let mut roots = lock(&self.roots);
            let already = roots.contains_key(&root.path);
            roots.insert(root.path.clone(), root.clone());
            already
        };
        if !already {
            lock(&self.status).pending += 1;
        }
        lock(&self.dirty_roots).insert(root.path);
        true
    }

    pub fn registered_roots(&self) -> Vec<Root> {
        lock(&self.roots).values().cloned().collect()
    }

    pub fn enqueue_path(&self, root: Root, path: &str) -> bool {
        self.enqueue(root, path, -1)
    }

    pub fn enqueue_persist(&self, root: Root, path: &str, append_from: i64, rewrite: bool) -> bool {
        self.enqueue(root, path, if rewrite { -1 } else { append_from })
    }

    /// Priorities a source already known to the catalog without making the
    /// caller retain its root metadata.
    pub fn enqueue_existing(&self, path: &str) -> bool {
        let row = self.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT root,source,scope,workspace_root FROM history_sources WHERE path=?1",
            )?;
            let mut rows = statement.query([clean_path(path)])?;
            let Some(row) = rows.next()? else {
                return Ok(None);
            };
            Ok(Some(Root {
                path: row.get(0)?,
                source: row.get(1)?,
                scope: row.get(2)?,
                workspace_root: row.get(3)?,
                subagents: false,
                archive: false,
            }))
        });
        match row {
            Ok(Some(root)) => self.enqueue(root, path, -1),
            _ => false,
        }
    }

    /// A path queued twice is one entry: a rewrite wins, otherwise the earliest
    /// append position does, because both describe the same tail.
    pub(crate) fn enqueue(&self, root: Root, path: &str, append_from: i64) -> bool {
        if path.trim().is_empty() {
            return false;
        }
        let path = clean_path(path);
        let mut queue = lock(&self.queue);
        if let Some(queued) = queue.entries.get_mut(&path) {
            queued.root = root;
            if queued.append_from < 0 || append_from < 0 {
                queued.append_from = -1;
            } else if append_from < queued.append_from {
                queued.append_from = append_from;
            }
            return true;
        }
        if queue.entries.len() >= self.opts.queue_capacity {
            drop(queue);
            lock(&self.dirty_roots).insert(root.path);
            return false;
        }
        queue
            .entries
            .insert(path.clone(), QueuedPath { root, append_from });
        queue.order.push(path);
        true
    }

    pub fn queued_len(&self) -> usize {
        lock(&self.queue).entries.len()
    }

    fn take_queued(&self) -> Option<(String, QueuedPath)> {
        let mut queue = lock(&self.queue);
        let path = queue.order.first().cloned()?;
        queue.order.remove(0);
        let queued = queue.entries.remove(&path)?;
        Some((path, queued))
    }

    /// Drains the queue and every dirty root until nothing is owed.
    pub fn flush(&self) -> Result<(), ProjectionError> {
        while let Some((path, queued)) = self.take_queued() {
            self.index_path(&queued.root, &path, 0, queued.append_from)?;
        }
        while let Some(root) = self.take_dirty_root() {
            self.reconcile_root(root)?;
        }
        Ok(())
    }

    /// Drains work while a root scan holds the turn, so a path queued during
    /// one scan is indexed under that scan's generation.
    pub(crate) fn drain_pending(&self, scanning: &Root, generation: i64) {
        while let Some((path, queued)) = self.take_queued() {
            let generation = if queued.root.path != scanning.path {
                0
            } else {
                generation
            };
            let _ = self.index_path(&queued.root, &path, generation, queued.append_from);
        }
    }

    /// Scans every registered root once; the doctor and reindex entry points.
    pub fn reconcile_registered_roots(&self) -> Result<(), ProjectionError> {
        for root in self.registered_roots() {
            self.reconcile_root(root)?;
        }
        Ok(())
    }

    /// Names the queue's head without consuming it, so a diagnostic can say
    /// which source a stalled drain is waiting on.
    pub fn queue_head(&self) -> Option<String> {
        lock(&self.queue)
            .order
            .first()
            .map(|path| Path::new(path).display().to_string())
    }
}
