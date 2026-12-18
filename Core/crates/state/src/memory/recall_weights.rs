use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Duration as ChronoDuration, Utc};

use super::Freshness;
use super::freshness::freshness_for;
use super::model::Memory;
use super::recall_block::make_snippet;
use super::recall_index::AutoRecallDoc;
use super::recall_types::RecallHit;
use super::{FactType, normalize_galaxy};
use crate::memory::retrieval::go_lowercase;

const ALIAS_WEIGHT: f64 = 0.6;
const RECENT_USE_WINDOW: ChronoDuration = ChronoDuration::days(30);
const RECENT_USE_BOOST: f64 = 1.1;
const CONSTRAINT_FLOOR: f64 = 0.08;
const MAX_CONSTRAINTS_HELD: usize = 3;
const GALAXY_SEEDS: usize = 3;
const MIN_GALAXY_NAME_RUNES: usize = 2;

pub(crate) const fn alias_weight() -> f64 {
    ALIAS_WEIGHT
}

pub(crate) fn importance_weight(memory: &Memory) -> f64 {
    1.0 + 0.15 * (memory.resolved_importance() - 2) as f64
}

pub(crate) fn recent_use_weight(memory: &Memory, now: DateTime<Utc>) -> f64 {
    if memory
        .last_used_at
        .is_some_and(|last| now.signed_duration_since(last) < RECENT_USE_WINDOW)
    {
        RECENT_USE_BOOST
    } else {
        1.0
    }
}

fn touched_galaxies(
    query: &str,
    hits: &[RecallHit],
    docs: &[AutoRecallDoc],
) -> BTreeMap<String, ()> {
    let lower = go_lowercase(query);
    let mut touched = BTreeMap::new();
    for doc in docs {
        let galaxy = normalize_galaxy(&doc.memory.galaxy);
        if galaxy.chars().count() >= MIN_GALAXY_NAME_RUNES && lower.contains(&go_lowercase(&galaxy))
        {
            touched.insert(galaxy, ());
        }
    }
    for hit in hits.iter().take(GALAXY_SEEDS) {
        let galaxy = normalize_galaxy(&hit.memory.galaxy);
        if !galaxy.is_empty() {
            touched.insert(galaxy, ());
        }
    }
    touched
}

pub(crate) fn constraint_hits_for(
    docs: &[AutoRecallDoc],
    hits: &[RecallHit],
    query_terms: &[String],
    query: &str,
    now: DateTime<Utc>,
    snippet_runes: usize,
) -> Vec<RecallHit> {
    let mut sorted = hits.to_vec();
    sorted.sort_by(|left, right| right.score.total_cmp(&left.score));
    let best = sorted.first().map_or(0.0, |hit| hit.score);
    let scored = hits
        .iter()
        .map(|hit| (hit.memory.id.clone(), hit.score))
        .collect::<BTreeMap<_, _>>();
    let touched = touched_galaxies(query, &sorted, docs);
    let mut out = Vec::new();
    for doc in docs {
        let memory = &doc.memory;
        if memory.fact_type != FactType::Constraint {
            continue;
        }
        let freshness = freshness_for(memory, now);
        if freshness == Freshness::Expired {
            continue;
        }
        let galaxy = normalize_galaxy(&memory.galaxy);
        let in_galaxy = !galaxy.is_empty() && touched.contains_key(&galaxy);
        let score = scored.get(&memory.id).copied().unwrap_or(0.0);
        let strong = best > 0.0 && score >= best * CONSTRAINT_FLOOR && score > 0.0;
        if !in_galaxy && !strong {
            continue;
        }
        out.push(RecallHit {
            memory: memory.clone(),
            score,
            freshness,
            reason: "constraint".to_owned(),
            snippet: make_snippet(&doc.text, query, query_terms, snippet_runes),
        });
    }
    out.sort_by(|left, right| {
        right
            .memory
            .resolved_importance()
            .cmp(&left.memory.resolved_importance())
            .then_with(|| left.memory.id.cmp(&right.memory.id))
    });
    out.truncate(MAX_CONSTRAINTS_HELD);
    out
}

pub(crate) fn without_hits(hits: Vec<RecallHit>, drop: &[RecallHit]) -> Vec<RecallHit> {
    let skip = drop
        .iter()
        .map(|hit| hit.memory.id.as_str())
        .collect::<BTreeSet<_>>();
    hits.into_iter()
        .filter(|hit| !skip.contains(hit.memory.id.as_str()))
        .collect()
}
