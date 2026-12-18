use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};

use super::Freshness;
use super::freshness::freshness_for;
use super::model::Memory;
use super::usage::link_key;

pub const GALAXY_SEEDS: usize = 3;
pub const LINK_WEIGHT_MIN: f64 = 2.0;
pub const MAX_NEIGHBORS: usize = 2;

#[derive(Clone, Debug, PartialEq)]
pub struct NeighborHit {
    pub memory: Memory,
    pub score: f64,
    pub freshness: Freshness,
    pub reason: String,
    pub snippet: String,
}

pub fn neighbors_of(
    seeds: &[Memory],
    docs: &[Memory],
    links: &BTreeMap<String, f64>,
    now: DateTime<Utc>,
) -> Vec<NeighborHit> {
    if links.is_empty() || seeds.is_empty() {
        return Vec::new();
    }
    let seed_ids = seeds
        .iter()
        .take(GALAXY_SEEDS)
        .map(|seed| seed.id.as_str())
        .collect::<Vec<_>>();
    let excluded = seeds
        .iter()
        .map(|seed| seed.id.as_str())
        .collect::<BTreeSet<_>>();
    let mut candidates = docs
        .iter()
        .filter(|doc| {
            !excluded.contains(doc.id.as_str()) && freshness_for(doc, now) != Freshness::Expired
        })
        .filter_map(|doc| {
            let mut best = 0.0;
            for seed in &seed_ids {
                let weight = links.get(&link_key(seed, &doc.id)).copied().unwrap_or(0.0);
                if weight > best {
                    best = weight;
                }
            }
            (best >= LINK_WEIGHT_MIN).then_some((doc, best))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.0.id.cmp(&right.0.id))
    });
    candidates
        .into_iter()
        .take(MAX_NEIGHBORS)
        .map(|(memory, _)| NeighborHit {
            freshness: freshness_for(memory, now),
            reason: "often used together".to_owned(),
            snippet: memory.description.trim().to_owned(),
            memory: memory.clone(),
            score: 0.0,
        })
        .collect()
}
