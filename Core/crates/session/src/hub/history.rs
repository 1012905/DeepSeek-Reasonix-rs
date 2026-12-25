//! The hub's history-projection read side (Go serve `historySearch`,
//! internal/frontend/serve/history_search.go, over `history.SearchSessions` and
//! its `SearchIndexStatus`/`SearchIndexProgress` pair): one search of the
//! disposable FTS projection, answered as the conversations whose words matched
//! beside the counters that say whether the answer reached every transcript.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::Path;
use std::sync::Arc;

use reasonix_contract::provider::{Message, Role};
use reasonix_state::historycatalog::{
    Candidate, Catalog, MAX_LIMIT, MAX_SNIPPET, SearchRequest, Status, session_snippet,
};
use reasonix_state::projectiondb::{ProjectionError, State};
use reasonix_state::sessionstore::display_index::scan_session_display_index;
use reasonix_state::sessionstore::preview::user_said_text;
use reasonix_state::sessionstore::session::load_session_messages;
use reasonix_state::store::session_stem;
use serde::{Deserialize, Serialize};

use super::Hub;

/// Go `history.SearchIndexFailed`: a source the projection could not read.
pub const REASON_FAILED: &str = "failed";
/// Go `history.SearchIndexBuilding`: work the projection has not reached.
pub const REASON_BUILDING: &str = "building";
/// Go `sessionSearchPool`: candidates read per conversation asked for.
pub const SESSION_POOL: usize = 4;
/// Go `history.maxLimit` beside its default: the conversations one answer holds.
pub const SESSION_LIMIT: usize = 20;
/// Go `history.SearchSessions`' kind pair: what a person said, and what answered.
pub const SESSION_KINDS: [&str; 2] = ["user_text", "assistant_text"];
/// Go `session_search.go:55`: an archived copy is not a conversation to list.
pub const SOURCE_ARCHIVE: &str = "archive";
/// Go `history.subagentsDir`: the folder a worker's transcript lives in.
pub const SUBAGENTS_DIR: &str = "subagents";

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
/// not the route envelope. Go's `historySearch` route answers `{hits, index}`,
/// which is `history_hits`, so this page keeps its own field names and a mount
/// that wants raw rows reads them here instead of misreading `hits`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryProjection {
    pub items: Vec<Candidate>,
    pub revision: u64,
    pub index: HistoryIndex,
}

/// Go `historySearchHit` / the shell's `HistoryHit`: one conversation whose
/// words matched, with the best passage that matched in it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryHit {
    pub path: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workspace: String,
    pub snippet: String,
    pub role: String,
    pub message_index: i64,
    pub score: f64,
}

/// Go `historySearchResponse` / the shell's `HistorySearch`: the hit view beside
/// the counters, and nothing else. Go stops the walk at `limit` conversations
/// and hands back no cursor, so a page past the cap is reached through
/// `history_search`, which pages raw candidates by the keyset.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistorySearch {
    pub hits: Vec<HistoryHit>,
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

/// Go `history.SearchSessions`' limit: `clamp(limit, 20, maxLimit)` with both
/// bounds at twenty, so an answer never lists more conversations than that.
fn session_limit(limit: usize) -> usize {
    if limit == 0 || limit > SESSION_LIMIT {
        SESSION_LIMIT
    } else {
        limit
    }
}

/// The candidate page Go reads for that many conversations: the caller's filters
/// — `scope`, `kinds`, `tool_name`, `roots`, `after` all reach the view — with the
/// session kind pair and the widened pool, both of which Go supplies itself.
fn candidate_request(request: &SearchRequest, limit: usize) -> SearchRequest {
    SearchRequest {
        kinds: if request.kinds.is_empty() {
            SESSION_KINDS
                .iter()
                .map(|kind| (*kind).to_string())
                .collect()
        } else {
            request.kinds.clone()
        },
        limit: limit.saturating_mul(SESSION_POOL).min(MAX_LIMIT),
        ..request.clone()
    }
}

/// Go `history.sessionID`: the transcript stem a conversation is opened by. The
/// projection indexes transcript names only, so the stem is the whole rule.
fn session_id(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| session_stem(Path::new(name)).to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Go `history.isSubagentPath`: a worker's transcript is not a conversation a
/// person opens from a list.
fn is_subagent_path(path: &str) -> bool {
    Path::new(path)
        .parent()
        .and_then(|parent| parent.file_name())
        .is_some_and(|dir| dir == OsStr::new(SUBAGENTS_DIR))
}

/// Go `history.candidateText`: the passage a row points at, or nothing when the
/// row no longer describes the message it was read from.
fn candidate_text(messages: &[Message], candidate: &Candidate) -> Option<String> {
    let index = usize::try_from(candidate.message_index).ok()?;
    let message = messages.get(index)?;
    let part = usize::try_from(candidate.part_index).ok();
    match candidate.kind.as_str() {
        "user_text" if message.role == Role::USER => Some(user_said_text(&message.content)),
        "assistant_text" if message.role == Role::ASSISTANT => Some(message.content.clone()),
        "tool_input" => {
            let call = message.tool_calls.get(part?)?;
            Some(
                format!("{} {}", call.name, call.arguments)
                    .trim()
                    .to_owned(),
            )
        }
        "tool_error" | "tool_output" if message.role == Role::TOOL => Some(
            format!("{} {}", message.name, message.content)
                .trim()
                .to_owned(),
        ),
        _ => None,
    }
}

/// Go `SearchSessions`' hit: the transcript, its name, and the centered passage.
fn hit_of(candidate: &Candidate, body: &str, query: &str) -> HistoryHit {
    let title = if candidate.session_title.is_empty() {
        candidate.topic_title.clone()
    } else {
        candidate.session_title.clone()
    };
    HistoryHit {
        path: candidate.session_path.clone(),
        id: session_id(&candidate.session_path),
        title,
        workspace: candidate.workspace_root.clone(),
        snippet: session_snippet(body, query, MAX_SNIPPET),
        role: candidate.role.clone(),
        message_index: candidate.message_index,
        score: candidate.score,
    }
}

/// Go `history.candidateTexts`: each transcript is read once per answer, and a
/// row that no longer describes its file is requeued instead of served.
struct CandidateTexts<'catalog> {
    catalog: &'catalog Catalog,
    loaded: HashMap<String, Vec<Message>>,
    failed: HashSet<String>,
}

impl<'catalog> CandidateTexts<'catalog> {
    fn new(catalog: &'catalog Catalog) -> Self {
        Self {
            catalog,
            loaded: HashMap::new(),
            failed: HashSet::new(),
        }
    }

    /// Go `candidateTexts.of`. A row whose passage the file no longer holds
    /// requeues the source, and the next row of that transcript still gets its
    /// chance: Go marks a transcript seen only once a passage answered.
    fn of(&mut self, candidate: &Candidate) -> Option<String> {
        if self.failed.contains(&candidate.session_path) {
            return None;
        }
        if !self.loaded.contains_key(&candidate.session_path) && !self.load(candidate) {
            return None;
        }
        let messages = self.loaded.get(&candidate.session_path)?;
        match candidate_text(messages, candidate) {
            Some(body) => Some(body),
            None => {
                self.catalog.enqueue_existing(&candidate.session_path);
                None
            }
        }
    }

    /// The read behind it: the row must still describe the file, and a
    /// transcript that cannot be opened is recorded as failed rather than left
    /// looking like a query that matched nothing.
    fn load(&mut self, candidate: &Candidate) -> bool {
        let path = Path::new(&candidate.session_path);
        let index = match scan_session_display_index(path) {
            Ok(index) => index,
            Err(_) => return self.reject(candidate),
        };
        let known = index.revision_known && !index.content_digest.is_empty();
        if known && index.content_digest != candidate.content_digest {
            return self.reject(candidate);
        }
        match load_session_messages(path) {
            Ok((messages, _, _)) => {
                self.loaded.insert(candidate.session_path.clone(), messages);
                true
            }
            Err(err) => {
                self.failed.insert(candidate.session_path.clone());
                self.catalog
                    .record_read_failure(&candidate.session_path, &err.to_string());
                false
            }
        }
    }

    /// A row whose file moved: hide it, and queue the source for a projection
    /// that has to re-read it before it answers again.
    fn reject(&mut self, candidate: &Candidate) -> bool {
        self.failed.insert(candidate.session_path.clone());
        self.catalog.enqueue_existing(&candidate.session_path);
        false
    }
}

/// The one classification both read sides share: a message is a request the
/// projection refused, anything else is the index failing to answer.
fn projection_refusal(error: ProjectionError) -> HistorySearchRefusal {
    match error {
        // `Catalog::search` raises a message only for a request it
        // refuses; every index fault arrives as a typed variant.
        ProjectionError::Message(_) => HistorySearchRefusal::QueryRefused,
        _ => HistorySearchRefusal::Projection,
    }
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
        let outcome = catalog.search(request).map_err(projection_refusal)?;
        Ok(HistoryProjection {
            items: outcome.items,
            revision: outcome.revision,
            index: HistoryIndex::of(&catalog.status()),
        })
    }

    /// The conversations whose words matched (Go `history.SearchSessions`): one
    /// hit per transcript carrying its best passage, archived copies and worker
    /// transcripts left out, beside the counters that bound the answer.
    pub fn history_hits(
        &self,
        request: &SearchRequest,
    ) -> Result<HistorySearch, HistorySearchRefusal> {
        let catalog = self
            .history_catalog()
            .ok_or(HistorySearchRefusal::NoProjection)?;
        let limit = session_limit(request.limit);
        let outcome = catalog
            .search(&candidate_request(request, limit))
            .map_err(projection_refusal)?;
        let pool = outcome.items.len();
        let mut texts = CandidateTexts::new(&catalog);
        let mut hits: Vec<HistoryHit> = Vec::with_capacity(limit.min(pool));
        let mut seen: HashSet<&str> = HashSet::with_capacity(pool);
        for candidate in &outcome.items {
            if seen.contains(candidate.session_path.as_str())
                || candidate.source == SOURCE_ARCHIVE
                || is_subagent_path(&candidate.session_path)
            {
                continue;
            }
            let Some(body) = texts.of(candidate) else {
                continue;
            };
            seen.insert(candidate.session_path.as_str());
            hits.push(hit_of(candidate, &body, &request.query));
            if hits.len() == limit {
                break;
            }
        }
        // Go reads the status after the search: a transcript whose body could not
        // be read has just been recorded as a failed source.
        Ok(HistorySearch {
            hits,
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
