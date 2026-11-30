use std::collections::BTreeMap;
use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use thiserror::Error;

use super::error::Error;
use super::model::{
    Memory, normalize_fact_scope, normalize_type, one_line, parse_fact_scope, trim_go_space_bytes,
};
use super::paths::slug;
use super::retrieval::{
    BM25Score, Counts, DocumentFrequency, KeepTopRelativeScore, MakeSnippet, QueryTerms, Tokens,
    go_lowercase,
};
use super::{FactScope, FactType, Store};

pub const DEFAULT_SEARCH_LIMIT: usize = 8;
pub const MAX_SEARCH_LIMIT: usize = 20;
pub const MAX_SEARCH_SNIPPET_RUNES: usize = 260;
pub const SEARCH_SCORE_FLOOR: f64 = 0.15;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SearchOptions {
    pub fact_type: Option<FactType>,
    pub scope: Option<FactScope>,
    pub limit: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MemoryHit {
    pub memory: Memory,
    pub score: f64,
    pub snippet: String,
}

#[derive(Clone, Debug)]
pub struct SearchReport {
    pub hits: Vec<MemoryHit>,
    pub omitted: usize,
    pub unreadable: Vec<super::FactReadError>,
}

#[derive(Debug, Error)]
pub enum SearchError {
    #[error("query is required")]
    QueryRequired,
    #[error("query must contain at least one letter or number")]
    NoSearchableTerms,
    #[error("type must be one of user, feedback, project, reference")]
    InvalidType,
    #[error("scope must be one of project, global")]
    InvalidScope,
    #[error(transparent)]
    Store(#[from] Error),
}

struct SearchDocument {
    memory: Memory,
    text: String,
    counts: BTreeMap<String, usize>,
    length: usize,
}

pub fn parse_search_type(value: &str) -> Result<Option<FactType>, SearchError> {
    let value = go_trim(value);
    if value.is_empty() {
        return Ok(None);
    }
    match go_lowercase(value).as_str() {
        "user" => Ok(Some(FactType::User)),
        "feedback" => Ok(Some(FactType::Feedback)),
        "project" => Ok(Some(FactType::Project)),
        "reference" => Ok(Some(FactType::Reference)),
        _ => Err(SearchError::InvalidType),
    }
}

pub fn parse_search_scope(value: &str) -> Result<Option<FactScope>, SearchError> {
    let value = go_trim(value);
    if value.is_empty() {
        return Ok(None);
    }
    parse_fact_scope(value)
        .map(Some)
        .ok_or(SearchError::InvalidScope)
}

pub fn clamp_search_limit(limit: i64) -> usize {
    if limit <= 0 {
        DEFAULT_SEARCH_LIMIT
    } else {
        (limit as usize).min(MAX_SEARCH_LIMIT)
    }
}

pub fn search_memories(
    store: &Store,
    query: &str,
    options: SearchOptions,
) -> Result<SearchReport, SearchError> {
    let query = go_trim(query);
    if query.is_empty() {
        return Err(SearchError::QueryRequired);
    }
    let query_terms = QueryTerms(query).map_err(|_| SearchError::NoSearchableTerms)?;
    let report = store.list_active()?;
    let memories = report
        .facts
        .into_iter()
        .filter(|memory| {
            options
                .fact_type
                .is_none_or(|wanted| normalize_type(memory.fact_type.as_str()) == wanted)
                && options.scope.is_none_or(|wanted| {
                    normalize_fact_scope(memory.resolved_scope().as_str()) == wanted
                })
        })
        .collect::<Vec<_>>();
    let mut docs = Vec::with_capacity(memories.len());
    for memory in memories {
        let text = memory_search_text(&memory);
        let terms = Tokens(&text);
        if terms.is_empty() {
            continue;
        }
        docs.push(SearchDocument {
            memory,
            counts: Counts(&terms),
            length: terms.len(),
            text,
        });
    }
    if docs.is_empty() {
        return Ok(SearchReport {
            hits: Vec::new(),
            omitted: 0,
            unreadable: report.unreadable,
        });
    }

    let counts = docs
        .iter()
        .map(|document| document.counts.clone())
        .collect::<Vec<_>>();
    let total_length = docs.iter().map(|document| document.length).sum::<usize>();
    let document_frequency = DocumentFrequency(&counts);
    let average_length = total_length as f64 / docs.len() as f64;
    let mut hits = Vec::new();
    for document in docs {
        let score = BM25Score(
            &document.counts,
            document.length,
            &query_terms,
            &document_frequency,
            counts.len(),
            average_length,
        );
        if score <= 0.0 {
            continue;
        }
        hits.push(MemoryHit {
            memory: document.memory,
            score,
            snippet: MakeSnippet(
                &document.text,
                query,
                &query_terms,
                MAX_SEARCH_SNIPPET_RUNES,
            ),
        });
    }
    hits.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| left.memory.name.cmp(&right.memory.name))
    });
    let ranked = hits.len();
    let hits = KeepTopRelativeScore(hits, SEARCH_SCORE_FLOOR, |hit| hit.score);
    let kept = hits.len();
    let limit = clamp_search_limit(options.limit);
    let omitted = count_omitted(ranked, kept, limit);
    let mut hits = hits;
    hits.truncate(limit);
    Ok(SearchReport {
        hits,
        omitted,
        unreadable: report.unreadable,
    })
}

pub fn format_memory_hits(
    query: &str,
    hits: &[MemoryHit],
    omitted: usize,
    now: DateTime<Utc>,
) -> String {
    if hits.is_empty() {
        return format!(
            "No saved memories matched {}.\n\n0 results does not prove the fact was never recorded. Try:\n1. Retry with 1-3 distinctive terms (function name, task id, rare phrase) instead of a long generic sentence.\n2. For exact literals that punctuation splits (URLs, ports, file paths, command flags), search one distinctive token or inspect the memory directory directly.\n3. For verbatim original wording or exact command output, use the history tool; saved memories may paraphrase.",
            go_json_quote(query)
        );
    }

    let mut output = format!("Memory search results for {}:\n", go_json_quote(query));
    for (index, hit) in hits.iter().enumerate() {
        let memory = &hit.memory;
        let scope = normalize_fact_scope(memory.resolved_scope().as_str());
        let fact_type = normalize_type(memory.fact_type.as_str());
        writeln!(
            output,
            "\n{}. score={:.3} id={} revision={} name={} scope={} type={} state={} title={}\n   reference: {}\n   description: {}\n   snippet: {}",
            index + 1,
            hit.score,
            memory.id,
            memory.revision,
            memory.name,
            scope.as_str(),
            fact_type.as_str(),
            memory.retention_state(now).as_str(),
            display_title(&memory.title, &memory.name),
            provider_memory_reference(memory),
            one_line(&memory.description),
            hit.snippet,
        )
        .expect("write to string");
    }
    if omitted > 0 {
        writeln!(
            output,
            "\n- omitted={omitted} additional fact(s) because of the result limit or the relevance floor"
        )
        .expect("write to string");
    }
    output.push_str(
        "\nUse operation=\"read\" with a stable memory id to inspect the full saved fact.",
    );
    go_trim(&output).to_owned()
}

fn memory_search_text(memory: &Memory) -> String {
    [
        memory.name.clone(),
        memory.title.clone(),
        normalize_type(memory.fact_type.as_str())
            .as_str()
            .to_owned(),
        normalize_fact_scope(memory.resolved_scope().as_str())
            .as_str()
            .to_owned(),
        memory.description.clone(),
        memory.keywords.clone(),
        String::from_utf8_lossy(memory.body.as_bytes()).into_owned(),
    ]
    .join("\n")
}

pub(super) fn count_omitted(ranked: usize, kept: usize, limit: usize) -> usize {
    ranked - kept + kept.saturating_sub(limit)
}

fn display_title(title: &str, name: &str) -> String {
    let title = one_line(title);
    if title.is_empty() {
        name.replace('-', " ")
    } else {
        title
    }
}

fn provider_memory_reference(memory: &Memory) -> String {
    format!(
        "{}/{}.md",
        normalize_fact_scope(memory.resolved_scope().as_str()).as_str(),
        slug(&memory.name)
    )
}

fn go_json_quote(value: &str) -> String {
    serde_json::to_string(value)
        .expect("serialize string")
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn go_trim(value: &str) -> &str {
    std::str::from_utf8(trim_go_space_bytes(value.as_bytes())).expect("trim valid UTF-8")
}
