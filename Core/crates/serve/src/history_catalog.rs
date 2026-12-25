//! The hub's disposable history projection (Go `history.NewIndexedSearcher`
//! registering `processHistoryCatalog`, and its lazy open goroutine). The
//! composition root builds the catalog and hands it to the hub, which never
//! opens one of its own.
//!
//! Go's catalog drains its own work on a worker goroutine; this port drains
//! synchronously so a caller never observes a half-applied batch
//! (docs/contracts/state.md §6), which makes the driver below the producer:
//! the scan runs off the boot path, on the catalog's reconcile interval.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use reasonix_config::{RootEnv, RootId};
use reasonix_session::hub::Hub;
use reasonix_state::historycatalog::{self, Catalog, Options, Root};
use reasonix_state::sessionstore::subagent_records::subagents_dir;

/// The roots one launch indexes (Go `NewIndexedSearcher`): the workspace's
/// session store and its subagent store, the global store likewise when it is a
/// different directory, and the archive.
pub fn catalog_roots(state_root: &Path, session_dir: &Path) -> Vec<Root> {
    let mut roots = Vec::new();
    let global = state_root.join("sessions");
    if !session_dir.as_os_str().is_empty() && session_dir != global.as_path() {
        let workspace = session_dir.to_string_lossy().into_owned();
        roots.push(root(
            &workspace, "project", "project", &workspace, false, false,
        ));
        let subagents = subagents_dir(session_dir).to_string_lossy().into_owned();
        roots.push(root(
            &subagents, "project", "project", &workspace, true, false,
        ));
    }
    if !state_root.as_os_str().is_empty() {
        let path = global.to_string_lossy().into_owned();
        roots.push(root(&path, "global", "global", "", false, false));
        let subagents = subagents_dir(&global).to_string_lossy().into_owned();
        roots.push(root(&subagents, "global", "global", "", true, false));
        let archive = state_root.join("archive").to_string_lossy().into_owned();
        roots.push(root(&archive, "archive", "global", "", false, true));
    }
    roots
}

fn root(
    path: &str,
    source: &str,
    scope: &str,
    workspace_root: &str,
    subagents: bool,
    archive: bool,
) -> Root {
    Root {
        path: path.to_owned(),
        source: source.to_owned(),
        scope: scope.to_owned(),
        workspace_root: workspace_root.to_owned(),
        subagents,
        archive,
    }
}

/// Binds the projection this hub searches. `None` is the honest answer of a
/// host that could not open it at all: the route then refuses by its code.
pub fn install(hub: &Hub, binding: &RootEnv, session_dir: &Path) -> Option<Arc<Catalog>> {
    let cache = binding.dir(RootId::Cache).to_string_lossy().into_owned();
    let catalog = match Catalog::open(Options {
        path: historycatalog::default_path(&cache),
        ..Options::default()
    }) {
        Ok(catalog) => Arc::new(catalog),
        Err(err) => {
            tracing::warn!(%err, "serve: history projection unavailable");
            return None;
        }
    };
    for root in catalog_roots(&hub.paths().state_root, session_dir) {
        catalog.register_root(root);
    }
    hub.set_history_catalog(catalog.clone());
    spawn_driver(catalog.clone());
    Some(catalog)
}

/// Indexes the registered roots after the boot has answered: the first pass
/// covers the transcripts this install already has, later ones follow the
/// catalog's own reconcile interval. A failed pass is a warning and the index
/// stays partial, which is what the route's `index` counters report.
fn spawn_driver(catalog: Arc<Catalog>) {
    let every = Duration::from_millis(catalog.options().reconcile_interval_ms.max(1) as u64);
    tokio::spawn(async move {
        loop {
            let scanning = catalog.clone();
            let pass = tokio::task::spawn_blocking(move || {
                scanning
                    .reconcile_registered_roots()
                    .and_then(|()| scanning.flush())
            });
            match pass.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => tracing::warn!(%err, "serve: history projection pass incomplete"),
                Err(err) => tracing::warn!(%err, "serve: history projection pass stopped"),
            }
            tokio::time::sleep(every).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named<'a>(roots: &'a [Root], source: &str) -> Vec<&'a Root> {
        roots.iter().filter(|root| root.source == source).collect()
    }

    /// Go `NewIndexedSearcher`'s set: the workspace's store and its worker
    /// folder, the global pair, and the archive — one root each, never a store
    /// listed twice as both.
    #[test]
    fn the_registered_set_names_each_store_once() {
        let state = std::env::temp_dir().join("history-roots-case");
        let project = state.join("projects").join("ws").join("sessions");
        let roots = catalog_roots(&state, &project);
        let project_roots = named(&roots, "project");
        assert_eq!(project_roots.len(), 2, "the store and its worker folder");
        assert!(
            project_roots
                .iter()
                .all(|root| root.workspace_root == project.to_string_lossy()),
            "a project root names the workspace its rows belong to"
        );
        assert_eq!(named(&roots, "global").len(), 2);
        let archive = named(&roots, "archive");
        assert_eq!(archive.len(), 1);
        assert!(
            archive[0].archive,
            "the archive root is the flag, not the name"
        );

        let shared = catalog_roots(&state, &state.join("sessions"));
        assert!(
            named(&shared, "project").is_empty(),
            "the global store is not indexed a second time as a project"
        );
        assert_eq!(shared.len(), 3, "the global pair and the archive");
    }
}
