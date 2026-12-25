//! The hub's history-projection read side (Go serve `historySearch`,
//! internal/frontend/serve/history_search.go, over `history.SearchSessions`'
//! status pair): one search of the disposable FTS projection, answered beside
//! the counters that say whether it reached every transcript. The route that
//! mounts it owns the hit view — a transcript path, its title, and the matching
//! passage are presentation the kernel does not invent here.

use std::sync::Arc;

use reasonix_state::historycatalog::{Candidate, Catalog, SearchRequest, Status};
use reasonix_state::projectiondb::{ProjectionError, State};
use serde::{Deserialize, Serialize};

use super::Hub;

/// Go `history.SearchIndexFailed`: a source the projection could not read.
pub const REASON_FAILED: &str = "failed";
/// Go `history.SearchIndexBuilding`: work the projection has not reached.
pub const REASON_BUILDING: &str = "building";

/// Go `historySearchIndex`: what the projection could answer for, in the
/// counters it already keeps.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryIndex {
    pub state: State,
    pub indexed: i64,
    pub total: i64,
    pub failed: i64,
    pub partial: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

impl HistoryIndex {
    /// Go `SearchIndexProgress`: an unreadable source outranks unfinished work,
    /// and either way a surface must not report the answer as a query that
    /// matched nothing. A degraded projection is not a stalled one, so once its
    /// counters agree it answered for every source it knows.
    pub fn of(status: &Status) -> Self {
        let (partial, reason) = if status.failed > 0 {
            (true, REASON_FAILED)
        } else if status.pending > 0 || (status.total > 0 && status.indexed < status.total) {
            (true, REASON_BUILDING)
        } else {
            (false, "")
        };
        Self {
            state: status.state,
            indexed: status.indexed,
            total: status.total,
            failed: status.failed,
            partial,
            reason: reason.to_string(),
        }
    }
}

/// The projection's answer to one search: the candidate page and the counters,
/// not the route envelope. Go's `historySearchResponse` carries `{hits, index}`,
/// where each hit is a transcript path plus the matching passage — a view this
/// seam does not invent, so the page keeps its own field names and the route
/// that mounts it builds `hits` from `items`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryProjection {
    pub items: Vec<Candidate>,
    pub revision: u64,
    pub index: HistoryIndex,
}

/// Why no search answer reached the caller. The identity is the variant, which
/// is what a route maps to one refusal code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistorySearchRefusal {
    /// This hub holds no projection at all (Go's nil process catalog).
    NoProjection,
    /// The projection refused the request itself, before reading the index.
    QueryRefused,
    /// The projection could not answer (Go's `history.search_failed`).
    Projection,
}

impl Hub {
    /// Installs the projection this hub searches (Go `processHistoryCatalog`).
    /// The composition root builds it; the hub never opens one of its own.
    pub fn set_history_catalog(&self, catalog: Arc<Catalog>) {
        *self
            .history
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(catalog);
    }

    /// The installed projection, if any.
    pub fn history_catalog(&self) -> Option<Arc<Catalog>> {
        self.history
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// One search of the projection (Go `GET /history/search`). The index state
    /// is read after the search, because a transcript the query reached but the
    /// projection could not read is recorded there during it.
    pub fn history_search(
        &self,
        request: &SearchRequest,
    ) -> Result<HistoryProjection, HistorySearchRefusal> {
        let catalog = self
            .history_catalog()
            .ok_or(HistorySearchRefusal::NoProjection)?;
        let outcome = catalog.search(request).map_err(|err| match err {
            // `Catalog::search` raises a message only for a request it
            // refuses; every index fault arrives as a typed variant.
            ProjectionError::Message(_) => HistorySearchRefusal::QueryRefused,
            _ => HistorySearchRefusal::Projection,
        })?;
        Ok(HistoryProjection {
            items: outcome.items,
            revision: outcome.revision,
            index: HistoryIndex::of(&catalog.status()),
        })
    }

    /// The projection's own counters, or what a hub with no projection must
    /// report: an answer covering nothing, which is not a query that missed.
    pub fn history_index(&self) -> HistoryIndex {
        match self.history_catalog() {
            Some(catalog) => HistoryIndex::of(&catalog.status()),
            None => HistoryIndex {
                state: State::Degraded,
                partial: true,
                reason: REASON_BUILDING.to_string(),
                ..HistoryIndex::default()
            },
        }
    }
}
