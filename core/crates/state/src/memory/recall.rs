use std::collections::{BTreeMap, BTreeSet};

use chrono::Utc;
use reasonix_core::simple_fold::equal as equal_fold;

use super::error::Error;
use super::freshness::freshness_for;
use super::model::{Memory, present_memory_time};
use super::neighbors::neighbors_of;
use super::recall_block::{
    DEFAULT_RECALL_CHARS, DEFAULT_RECALL_LIMIT, MAX_SHADOW_RECALL_HITS, build_recall_block,
    make_snippet,
};
use super::recall_index::recall_identity_keys;
use super::recall_weights::{
    alias_weight, constraint_hits_for, importance_weight, recent_use_weight, without_hits,
};
use super::retrieval::{
    BM25Score, DocumentFrequency, KeepTopRelativeScore, QueryTerms, RankV2, compact_whitespace,
    go_lowercase, is_digit, is_upper,
};
use super::{FactScope, Freshness, Store, retention_weight};

pub use super::recall_index::{RecallIndex, build_recall_index};
pub use super::recall_types::{
    Override, RecallHit, RecallOptions, RecallResult, ShadowHit, SuppressionCode,
};

const READ_FAILURE_BLOCK: &str = "Background memory could not be read. Saved facts may exist; recall is unavailable for this turn.";

pub(crate) fn recall_char_budget(value: i64) -> i64 {
    if value <= 0 {
        DEFAULT_RECALL_CHARS
    } else {
        value
    }
}

pub(crate) fn recall_limit(value: i64) -> i64 {
    if value <= 0 {
        DEFAULT_RECALL_LIMIT
    } else {
        value
    }
}

fn recall_snippet_runes(options: RecallOptions) -> usize {
    (recall_char_budget(options.max_chars) / recall_limit(options.limit)) as usize
}

pub(crate) fn generic_recall_query(query: &str) -> bool {
    let normalized = go_lowercase(&compact_whitespace(query));
    matches!(
        normalized.as_str(),
        "continue"
            | "please continue"
            | "go on"
            | "next"
            | "ok"
            | "okay"
            | "yes"
            | "no"
            | "继续"
            | "好的"
            | "好"
            | "是"
            | "否"
            | "下一步"
    )
}

pub(crate) fn recall_read_failure(mut result: RecallResult, error: Error) -> RecallResult {
    result.store_error_code = Some(error.code());
    result.store_error = Some(error);
    result.suppress(SuppressionCode::StoreUnreadable, "memory store unreadable");
    result.set_block(READ_FAILURE_BLOCK.to_owned());
    result.used_chars = 0;
    result
}

pub(crate) fn recall_read_failure_code(
    mut result: RecallResult,
    code: &'static str,
) -> RecallResult {
    result.store_error_code = Some(code);
    result.suppress(SuppressionCode::StoreUnreadable, "memory store unreadable");
    result.set_block(READ_FAILURE_BLOCK.to_owned());
    result.used_chars = 0;
    result
}

pub fn auto_recall(store: &Store, query: &str, options: RecallOptions) -> RecallResult {
    let query = query.trim().to_owned();
    let mut result = RecallResult::new(query.clone(), recall_char_budget(options.max_chars));
    if generic_recall_query(&query) {
        result.suppress(SuppressionCode::GenericTurn, "generic user turn");
        return result;
    }
    let index = match build_recall_index(store) {
        Ok(index) => index,
        Err(error) => return recall_read_failure(result, error),
    };
    auto_recall_indexed(index.as_ref(), &query, options)
}

fn shadow_rank_v2(query: &str, index: &RecallIndex) -> Vec<ShadowHit> {
    RankV2(query, &index.fielded)
        .into_iter()
        .take(MAX_SHADOW_RECALL_HITS)
        .map(|hit| ShadowHit {
            id: hit.id,
            score: hit.score,
        })
        .collect()
}

pub fn auto_recall_indexed(
    index: Option<&RecallIndex>,
    query: &str,
    options: RecallOptions,
) -> RecallResult {
    let query = query.trim().to_owned();
    let mut result = RecallResult::new(query.clone(), recall_char_budget(options.max_chars));
    let Some(index) = index else {
        result.suppress(SuppressionCode::EmptyStore, "memory store is empty");
        return result;
    };
    result.unreadable = index.unreadable.clone();
    result.shadow_hits = shadow_rank_v2(&query, index);
    let query_terms = match QueryTerms(&query) {
        Ok(terms) => terms,
        Err(_) => {
            result.suppress(SuppressionCode::NoSearchableTerms, "no searchable terms");
            return result;
        }
    };
    let docs = &index.docs;
    if docs.is_empty() {
        if let Some(error) = result.unreadable.first() {
            let error = Error::FactRead(error.clone());
            return recall_read_failure(result, error);
        }
        result.suppress(SuppressionCode::EmptyStore, "memory store is empty");
        return result;
    }
    let counts = docs
        .iter()
        .map(|doc| doc.counts.clone())
        .collect::<Vec<_>>();
    let main_len = docs.iter().map(|doc| doc.main_length).sum::<usize>();
    let alias_len = docs.iter().map(|doc| doc.alias_length).sum::<usize>();
    let df = DocumentFrequency(&counts);
    let avg_main = main_len as f64 / docs.len() as f64;
    let avg_alias = alias_len as f64 / docs.len() as f64;
    let snippet_runes = recall_snippet_runes(options);
    let now = options
        .now
        .filter(present_memory_time)
        .unwrap_or_else(Utc::now);
    let mut hits = Vec::new();
    for doc in docs {
        let matched = query_terms
            .iter()
            .filter(|term| doc.counts.get(*term).copied().unwrap_or(0) > 0)
            .cloned()
            .collect::<Vec<_>>();
        if !strong_recall_match(&query, &query_terms, &matched) {
            continue;
        }
        let raw = BM25Score(
            &doc.main_counts,
            doc.main_length,
            &query_terms,
            &df,
            docs.len(),
            avg_main,
        ) + alias_weight()
            * BM25Score(
                &doc.alias_counts,
                doc.alias_length,
                &query_terms,
                &df,
                docs.len(),
                avg_alias,
            );
        if raw <= 0.0 {
            continue;
        }
        let mut score = raw * importance_weight(&doc.memory) * recent_use_weight(&doc.memory, now);
        if doc.memory.resolved_scope() == FactScope::Project {
            score *= 1.08;
        }
        let freshness = freshness_for(&doc.memory, now);
        if freshness == Freshness::Expired {
            continue;
        }
        score *= retention_weight(doc.memory.retention(now));
        hits.push(RecallHit {
            memory: doc.memory.clone(),
            score,
            freshness,
            reason: recall_reason(&matched, doc.memory.resolved_scope()),
            snippet: make_snippet(&doc.text, &query, &query_terms, snippet_runes),
        });
    }
    let constraints = constraint_hits_for(docs, &hits, &query_terms, &query, now, snippet_runes);
    if hits.is_empty() && constraints.is_empty() {
        result.suppress(
            SuppressionCode::NoDistinctiveMatch,
            "no sufficiently distinctive match",
        );
        return result;
    }
    hits.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| right.memory.updated_at.cmp(&left.memory.updated_at))
            .then_with(|| left.memory.id.cmp(&right.memory.id))
    });
    let mut hits = KeepTopRelativeScore(hits, 0.24, |hit| hit.score);
    let limit = recall_limit(options.limit) as usize;
    if hits.len() > limit {
        result.omitted_by_limit = hits.len() - limit;
        hits.truncate(limit);
    }
    let seeds = hits
        .iter()
        .map(|hit| hit.memory.clone())
        .collect::<Vec<_>>();
    let pool = docs
        .iter()
        .map(|doc| doc.memory.clone())
        .collect::<Vec<_>>();
    let mut hits = hits
        .into_iter()
        .chain(
            neighbors_of(&seeds, &pool, &index.links, now)
                .into_iter()
                .map(|hit| RecallHit {
                    memory: hit.memory,
                    score: hit.score,
                    freshness: hit.freshness,
                    reason: hit.reason,
                    snippet: hit.snippet,
                }),
        )
        .collect::<Vec<_>>();
    hits = constraints
        .iter()
        .cloned()
        .chain(without_hits(hits, &constraints))
        .collect();
    let (selected, block, omitted_by_budget) =
        build_recall_block(hits, result.char_budget, result.omitted_by_limit);
    result.hits = selected;
    result.omitted_by_budget = omitted_by_budget;
    result.set_block(block);
    if result.hits.is_empty() {
        result.suppress(
            SuppressionCode::OverBudget,
            "matched facts exceeded recall budget",
        );
    }
    result
}

fn strong_recall_match(query: &str, query_terms: &[String], matched: &[String]) -> bool {
    if matched.len() >= 2 {
        return true;
    }
    if matched.len() != 1 {
        return false;
    }
    let term = &matched[0];
    if query_terms.len() <= 2 && term.chars().count() >= 6 {
        return true;
    }
    distinctive_query_term(query, term)
}

fn distinctive_query_term(query: &str, normalized_term: &str) -> bool {
    for field in query.split_whitespace() {
        let trimmed = field.trim_matches(
            &[
                '#', '(', ')', '[', ']', '{', '}', '<', '>', ',', ';', ':', '\'', '"', '`', '!',
                '?', '=', '+', '*', '/', '\\', '|',
            ][..],
        );
        if !equal_fold(trimmed, normalized_term) {
            continue;
        }
        if trimmed.chars().any(is_digit)
            || trimmed.contains('_')
            || trimmed
                .chars()
                .enumerate()
                .any(|(index, ch)| index > 0 && is_upper(ch))
        {
            return true;
        }
    }
    query.contains(&format!("#{normalized_term}")) || query.contains(&format!("{normalized_term}."))
}

fn recall_reason(matched: &[String], scope: FactScope) -> String {
    let matched = matched.iter().take(4).cloned().collect::<Vec<_>>();
    format!("matched {}; {} scope", matched.join(", "), scope.as_str())
}

#[allow(non_snake_case)]
pub fn FindOverrides(all: Vec<Memory>) -> Vec<Override> {
    let mut projects = BTreeMap::new();
    for memory in &all {
        if memory.resolved_scope() != FactScope::Project {
            continue;
        }
        for key in recall_identity_keys(memory) {
            projects.insert(key, memory.clone());
        }
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for memory in &all {
        if memory.resolved_scope() != FactScope::Global {
            continue;
        }
        for key in recall_identity_keys(memory) {
            let Some(project) = projects.get(&key) else {
                continue;
            };
            let pair = format!(
                "{}\0{}\0{}\0{}",
                project.id, memory.id, project.name, memory.name
            );
            if !seen.insert(pair) {
                break;
            }
            out.push(Override {
                project: project.clone(),
                global: memory.clone(),
                key,
            });
            break;
        }
    }
    out.sort_by(|left, right| {
        left.project
            .name
            .cmp(&right.project.name)
            .then_with(|| left.global.id.cmp(&right.global.id))
    });
    out
}
