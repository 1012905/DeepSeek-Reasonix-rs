//! BM25 search over the projection, with a stable keyset cursor.

use std::path::Path;

use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use serde::{Deserialize, Serialize};

use super::Catalog;
use crate::memory::retrieval::{MakeSnippet, NoSearchableTerms, QueryTerms};
use crate::projectiondb::ProjectionError;

/// Go `history.maxSnippet`: the rune ceiling on the passage a hit shows.
pub const MAX_SNIPPET: usize = 240;

const CANDIDATE_COLUMNS: &str = "d.id AS id,d.source_path AS source_path,s.root AS root,
    s.source AS source,s.scope AS scope,s.workspace_root AS workspace_root,
    s.content_digest AS content_digest,d.message_index AS message_index,
    d.part_index AS part_index,d.role AS role,d.kind AS kind,d.tool_name AS tool_name,
    bm25(history_fts) AS rank,s.custom_title AS custom_title,s.topic_title AS topic_title,
    s.last_activity_at AS last_activity_at
    FROM history_fts JOIN history_documents d ON d.id=history_fts.rowid
    JOIN history_sources s ON s.path=d.source_path";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SearchRequest {
    pub query: String,
    pub scope: String,
    pub workspace_root: String,
    pub kinds: Vec<String>,
    pub tool_name: String,
    pub limit: usize,
    pub roots: Vec<String>,
    pub after: Option<SearchCursor>,
}

/// A stable keyset over SQLite's BM25 rank and deterministic tie-break keys.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchCursor {
    pub rank: f64,
    pub session_path: String,
    pub message_index: i64,
    pub part_index: i64,
    pub row_id: i64,
}

impl SearchCursor {
    /// The keyset a page ends on: the candidate's own ordering tuple, so the
    /// next page resumes after every row the caller read, kept or dropped.
    pub fn after_candidate(candidate: &super::Candidate) -> Self {
        Self {
            rank: candidate.rank,
            session_path: candidate.session_path.clone(),
            message_index: candidate.message_index,
            part_index: candidate.part_index,
            row_id: candidate.row_id,
        }
    }
}

/// Go `retrieval.MakeSnippet(body, query, terms, maxSnippet)`: the passage a hit
/// shows, whitespace-compacted and centered near the match.
pub fn session_snippet(body: &str, query: &str, max_runes: usize) -> String {
    let terms = QueryTerms(query).unwrap_or_default();
    MakeSnippet(body, query, &terms, max_runes)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub items: Vec<super::Candidate>,
    pub revision: u64,
    /// The catalog has unindexed work, so the caller may merge the exact
    /// reader's results and expect more hits than this projection holds.
    pub partial: bool,
}

impl Catalog {
    pub fn search(&self, request: &SearchRequest) -> Result<SearchResult, ProjectionError> {
        let mut out = SearchResult {
            revision: self.revision(),
            partial: self.status().pending > 0,
            ..SearchResult::default()
        };
        let terms = match QueryTerms(&request.query) {
            Ok(terms) => terms,
            Err(NoSearchableTerms) => {
                return Err(ProjectionError::message(
                    "query must contain at least one letter or number",
                ));
            }
        };
        let limit = match request.limit {
            0 => super::DEFAULT_LIMIT,
            limit => limit.min(super::MAX_LIMIT),
        };
        let match_expression = terms
            .iter()
            .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" OR ");
        let mut where_parts = vec![
            "history_fts MATCH ?".to_string(),
            "s.health='ok'".to_string(),
            "s.missing_since=0".to_string(),
        ];
        let mut args: Vec<Value> = vec![Value::Text(match_expression)];
        if request.scope == "project" {
            where_parts.push("s.scope='project'".to_string());
            where_parts.push("s.workspace_root=?".to_string());
            args.push(Value::Text(request.workspace_root.trim().to_string()));
        }
        if !request.kinds.is_empty() {
            let placeholders = vec!["?"; request.kinds.len()].join(",");
            where_parts.push(format!("d.kind IN ({placeholders})"));
            for kind in &request.kinds {
                args.push(Value::Text(kind.clone()));
            }
        }
        let tool = request.tool_name.trim();
        if !tool.is_empty() {
            where_parts.push("d.tool_name=?".to_string());
            args.push(Value::Text(tool.to_string()));
        }
        if !request.roots.is_empty() {
            let mut placeholders = Vec::new();
            for root in &request.roots {
                if root.trim().is_empty() {
                    continue;
                }
                placeholders.push("?");
                args.push(Value::Text(super::clean_path(root)));
            }
            if !placeholders.is_empty() {
                where_parts.push(format!("s.root IN ({})", placeholders.join(",")));
            }
        }
        let base_query = format!(
            "SELECT {CANDIDATE_COLUMNS} WHERE {}",
            where_parts.join(" AND ")
        );
        let query = match &request.after {
            None => format!(
                "{base_query} ORDER BY bm25(history_fts),d.source_path,d.message_index,d.part_index,d.id LIMIT ?"
            ),
            Some(after) => {
                let rank = Value::Real(after.rank);
                let path = Value::Text(after.session_path.clone());
                let message = Value::Integer(after.message_index);
                let part = Value::Integer(after.part_index);
                args.push(rank.clone());
                args.extend([rank.clone(), path.clone()]);
                args.extend([rank.clone(), path.clone(), message.clone()]);
                args.extend([rank.clone(), path.clone(), message.clone(), part.clone()]);
                args.extend([rank, path, message, part, Value::Integer(after.row_id)]);
                format!(
                    "WITH ranked AS MATERIALIZED ({base_query})
                     SELECT * FROM ranked WHERE rank>? OR (rank=? AND source_path>?) OR
                     (rank=? AND source_path=? AND message_index>?) OR
                     (rank=? AND source_path=? AND message_index=? AND part_index>?) OR
                     (rank=? AND source_path=? AND message_index=? AND part_index=? AND id>?)
                     ORDER BY rank,source_path,message_index,part_index,id LIMIT ?"
                )
            }
        };
        args.push(Value::Integer(limit as i64));
        let guard = super::lock(&self.conn);
        let mut statement = guard.prepare(&query)?;
        let mut rows = statement.query(params_from_iter(args))?;
        while let Some(row) = rows.next()? {
            let mut item = super::Candidate {
                row_id: row.get(0)?,
                session_path: row.get(1)?,
                root: row.get(2)?,
                source: row.get(3)?,
                scope: row.get(4)?,
                workspace_root: row.get(5)?,
                content_digest: row.get(6)?,
                message_index: row.get(7)?,
                part_index: row.get(8)?,
                role: row.get(9)?,
                kind: row.get(10)?,
                tool_name: row.get(11)?,
                rank: row.get(12)?,
                session_title: row.get(13)?,
                topic_title: row.get(14)?,
                last_activity_at: row.get(15)?,
                score: 0.0,
            };
            if !catalog_path_within(&item.session_path, &item.root) {
                continue;
            }
            item.score = if item.rank < 0.0 {
                -item.rank
            } else {
                1.0 / (1.0 + item.rank)
            };
            out.items.push(item);
        }
        Ok(out)
    }
}

/// The post-filter: a row is a hit only if its transcript still sits under the
/// root that indexed it.
pub fn catalog_path_within(path: &str, root: &str) -> bool {
    let path = Path::new(path.trim());
    let root = Path::new(root.trim());
    let (Ok(absolute_path), Ok(absolute_root)) = (absolute(path), absolute(root)) else {
        return false;
    };
    match absolute_path.strip_prefix(&absolute_root) {
        Ok(rest) => rest.as_os_str().is_empty() || !rest.starts_with(".."),
        Err(_) => false,
    }
}

fn absolute(path: &Path) -> Result<std::path::PathBuf, std::io::Error> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::env::current_dir().map(|dir| dir.join(path))
    }
}

/// Reads the index's own tables, not the sources: only the projection knows
/// what it recorded as unreadable, and why.
pub(crate) fn failure_page(
    conn: &Connection,
    limit: i64,
) -> rusqlite::Result<Vec<crate::projectiondb::Failure>> {
    let mut statement = conn.prepare(
        "SELECT path,health,last_error FROM history_sources WHERE health='corrupt' ORDER BY path LIMIT ?1",
    )?;
    let mut rows = statement.query([limit])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(crate::projectiondb::Failure {
            path: row.get(0)?,
            health: row.get(1)?,
            last_error: row.get(2)?,
        });
    }
    Ok(out)
}
