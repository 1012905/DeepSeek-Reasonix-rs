//! Receipt store (contract §18.8): the bounded, in-process ledger of
//! irreversible and compensatable effects recovery reads before it resumes.

use crate::effectscope::{EffectClass, EffectReceipt, EffectScope};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};

/// Generations retained before the oldest is dropped whole.
pub const DEFAULT_RECEIPT_GENERATION_LIMIT: usize = 32;
/// Receipts retained per generation before the oldest are dropped.
pub const DEFAULT_RECEIPT_PER_GENERATION_LIMIT: usize = 256;

/// What the ledger hands a store whose keys a dropped receipt made unreachable.
type EvictHook = dyn Fn(&EffectReceipt) + Send + Sync;

/// The ledger deliberately keeps only recent in-process recovery evidence, and
/// bounds both dimensions independently: a generation can record many
/// provider and file effects. Retention is not persistence — crash recovery
/// stays outside this contract.
#[derive(Default)]
pub struct ReceiptStore {
    by_id: HashMap<String, EffectReceipt>,
    by_generation: HashMap<u64, GenerationBucket>,
    generation_order: VecDeque<u64>,
    generation_limit: usize,
    per_generation_limit: usize,
    evicted_through: u64,
    evicted_zero: bool,
    sequence: u64,
    on_evict: Option<Box<EvictHook>>,
}

#[derive(Default)]
struct GenerationBucket {
    ids: Vec<String>,
    truncated: bool,
}

impl ReceiptStore {
    /// An empty ledger with the frozen retention bounds.
    pub fn new() -> Self {
        Self::with_limits(
            DEFAULT_RECEIPT_GENERATION_LIMIT,
            DEFAULT_RECEIPT_PER_GENERATION_LIMIT,
            None,
        )
    }

    /// An empty ledger with the bounds a caller needs for a bounded test.
    /// A limit below one is raised to one: a ledger that keeps nothing could
    /// only ever report a truncated history.
    pub fn with_limits(
        generation_limit: usize,
        per_generation_limit: usize,
        on_evict: Option<Box<EvictHook>>,
    ) -> Self {
        Self {
            generation_limit: generation_limit.max(1),
            per_generation_limit: per_generation_limit.max(1),
            on_evict,
            ..Default::default()
        }
    }

    /// Names the ledger's owner, so an eviction can be routed to the stores
    /// whose keys a dropped receipt made unreachable.
    pub fn on_evict(&mut self, hook: impl Fn(&EffectReceipt) + Send + Sync + 'static) {
        self.on_evict = Some(Box::new(hook));
    }

    /// Inserts or updates a receipt. An irreversible receipt never claims the
    /// external work was undone.
    pub fn record(&mut self, mut receipt: EffectReceipt) -> Vec<EffectReceipt> {
        if receipt.class == EffectClass::Irreversible
            && matches!(
                receipt.compensation_status.as_str(),
                "applied" | "rolled_back" | ""
            )
        {
            receipt.compensation_status = "not_applicable".to_owned();
        }
        if receipt.id.is_empty() {
            self.sequence += 1;
            receipt.id = format!("receipt-{}", self.sequence);
        }
        if let Some(previous) = self.by_id.get(&receipt.id).cloned()
            && previous.generation != receipt.generation
            && receipt.generation != 0
        {
            // A receipt ID is an update key only within one generation, so
            // reusing one across generations keeps both generations' evidence.
            receipt.id = format!("{}#gen-{}", receipt.id, receipt.generation);
        }
        if let Some(previous) = self.by_id.get(&receipt.id).cloned() {
            if receipt.generation == 0 {
                receipt.generation = previous.generation;
            }
            if receipt.owner.is_empty() {
                receipt.owner = previous.owner;
            }
            if receipt.component.is_empty() {
                receipt.component = previous.component;
            }
            if receipt.started_at.is_empty() {
                receipt.started_at = previous.started_at;
            }
            if receipt.completed_at.is_empty() {
                receipt.completed_at = previous.completed_at;
            }
        }
        if receipt.started_at.is_empty() {
            receipt.started_at = crate::effectscope::now_rfc3339();
        }

        let id = receipt.id.clone();
        let generation = receipt.generation;
        let existed = self.by_id.contains_key(&id);
        self.by_id.insert(id.clone(), receipt);
        if !existed {
            let bucket = self.by_generation.entry(generation).or_default();
            if bucket.ids.is_empty() {
                self.generation_order.push_back(generation);
            }
            bucket.ids.push(id);
        }
        let evicted = self.trim();
        for receipt in &evicted {
            if let Some(hook) = self.on_evict.as_ref() {
                hook(receipt);
            }
        }
        evicted
    }

    /// The receipt under an ID.
    pub fn get(&self, id: &str) -> Option<&EffectReceipt> {
        self.by_id.get(id)
    }

    /// Every receipt of one generation, in record order.
    pub fn for_generation(&self, generation: u64) -> Vec<EffectReceipt> {
        self.generation_snapshot(generation).0
    }

    /// How many generations the ledger still holds.
    pub fn generations(&self) -> usize {
        self.generation_order.len()
    }

    /// The receipts of one generation, and whether its history was cut short by
    /// eviction or by trimming the bucket.
    pub fn generation_snapshot(&self, generation: u64) -> (Vec<EffectReceipt>, bool) {
        let evicted = (generation == 0 && self.evicted_zero)
            || (generation != 0 && generation <= self.evicted_through);
        let Some(bucket) = self.by_generation.get(&generation) else {
            return (Vec::new(), evicted);
        };
        let receipts = bucket
            .ids
            .iter()
            .filter_map(|id| self.by_id.get(id))
            .cloned()
            .collect();
        (receipts, bucket.truncated || evicted)
    }

    /// Drops whole old generations first, then the oldest receipts of an
    /// overfull generation, and returns what went.
    fn trim(&mut self) -> Vec<EffectReceipt> {
        let mut evicted = Vec::new();
        while self.generation_order.len() > self.generation_limit {
            let Some(generation) = self.generation_order.pop_front() else {
                break;
            };
            if let Some(bucket) = self.by_generation.remove(&generation) {
                for id in bucket.ids {
                    if let Some(receipt) = self.by_id.remove(&id) {
                        evicted.push(receipt);
                    }
                }
            }
            if generation == 0 {
                self.evicted_zero = true;
            } else if generation > self.evicted_through {
                self.evicted_through = generation;
            }
        }
        let mut generations: Vec<u64> = self.by_generation.keys().copied().collect();
        generations.sort_unstable();
        for generation in generations {
            let overflow = {
                let Some(bucket) = self.by_generation.get_mut(&generation) else {
                    continue;
                };
                if bucket.ids.len() <= self.per_generation_limit {
                    continue;
                }
                bucket
                    .ids
                    .drain(..bucket.ids.len() - self.per_generation_limit)
                    .collect::<Vec<_>>()
            };
            if let Some(bucket) = self.by_generation.get_mut(&generation) {
                bucket.truncated = true;
            }
            for id in overflow {
                if let Some(receipt) = self.by_id.remove(&id) {
                    evicted.push(receipt);
                }
            }
        }
        evicted
    }

    /// Copies a scope's receipts into the ledger.
    pub fn ingest_scope(&mut self, scope: &EffectScope) -> Vec<EffectReceipt> {
        let mut evicted = Vec::new();
        for receipt in scope.receipts() {
            evicted.extend(self.record(receipt));
        }
        evicted
    }

    /// Whether checkpoint resume can claim a clean state for `generation`.
    pub fn assess_recoverability(&self, generation: u64) -> Recoverability {
        let (receipts, truncated) = self.generation_snapshot(generation);
        let mut out = Recoverability {
            clean: true,
            has_irreversible: false,
            blocking: Vec::new(),
            notes: Vec::new(),
        };
        if truncated {
            out.clean = false;
            out.blocking.push("receipt-history-truncated".to_owned());
            out.notes
                .push("receipt history was evicted; clean rollback cannot be proven".to_owned());
        }
        for receipt in receipts {
            match receipt.class {
                EffectClass::Irreversible => {
                    out.has_irreversible = true;
                    out.clean = false;
                    out.notes.push(format!(
                        "irreversible effect {} cannot be rolled back",
                        receipt.id
                    ));
                }
                EffectClass::Compensatable
                    if matches!(
                        receipt.compensation_status.as_str(),
                        "failed" | "" | "prior_truncated"
                    ) =>
                {
                    out.clean = false;
                    out.blocking.push(receipt.id.clone());
                    out.notes.push(format!(
                        "compensatable effect {} not fully compensated",
                        receipt.id
                    ));
                }
                _ => {}
            }
        }
        out
    }
}

/// Whether a generation's external effects allow a clean resume. Irreversible
/// completed work blocks the clean-rollback claim without blocking the resume.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recoverability {
    pub clean: bool,
    #[serde(rename = "hasIrreversible")]
    pub has_irreversible: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocking: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effectscope::{Effect, EffectClass};

    fn receipt(id: &str, generation: u64, class: EffectClass) -> EffectReceipt {
        EffectReceipt {
            id: id.into(),
            owner: "write_file".into(),
            generation,
            component: String::new(),
            class,
            started_at: String::new(),
            completed_at: String::new(),
            compensation_status: String::new(),
            error: String::new(),
        }
    }

    #[test]
    fn an_irreversible_receipt_never_claims_the_work_was_undone() {
        let mut store = ReceiptStore::new();
        store.record(EffectReceipt {
            compensation_status: "applied".into(),
            ..receipt("submit", 1, EffectClass::Irreversible)
        });
        assert_eq!(
            store.get("submit").unwrap().compensation_status,
            "not_applicable"
        );
        store.record(EffectReceipt {
            compensation_status: "rolled_back".into(),
            ..receipt("send", 1, EffectClass::Irreversible)
        });
        assert_eq!(
            store.get("send").unwrap().compensation_status,
            "not_applicable"
        );
        store.record(receipt("bare", 1, EffectClass::Irreversible));
        assert_eq!(
            store.get("bare").unwrap().compensation_status,
            "not_applicable"
        );
        let kept = receipt("write", 1, EffectClass::Compensatable);
        store.record(kept);
        assert!(store.get("write").unwrap().compensation_status.is_empty());
        assert!(!store.get("submit").unwrap().started_at.is_empty());
    }

    #[test]
    fn an_unnamed_receipt_is_sequenced_and_a_reused_id_keeps_both_generations() {
        let mut store = ReceiptStore::new();
        store.record(receipt("", 1, EffectClass::Irreversible));
        store.record(receipt("", 1, EffectClass::Irreversible));
        assert_eq!(
            store
                .for_generation(1)
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["receipt-1", "receipt-2"]
        );
        store.record(receipt("shared", 2, EffectClass::Compensatable));
        store.record(receipt("shared", 3, EffectClass::Compensatable));
        assert!(store.get("shared").is_some());
        assert!(store.get("shared#gen-3").is_some());
        assert_eq!(store.get("shared#gen-3").unwrap().generation, 3);
    }

    #[test]
    fn an_update_under_one_id_fills_in_what_the_caller_left_out() {
        let mut store = ReceiptStore::new();
        store.record(EffectReceipt {
            component: "file.txt".into(),
            ..receipt("write", 7, EffectClass::Compensatable)
        });
        let started = store.get("write").unwrap().started_at.clone();
        store.record(EffectReceipt {
            id: "write".into(),
            owner: String::new(),
            generation: 0,
            component: String::new(),
            class: EffectClass::Compensatable,
            started_at: String::new(),
            completed_at: "later".into(),
            compensation_status: "applied".into(),
            error: String::new(),
        });
        let merged = store.get("write").unwrap();
        assert_eq!(merged.generation, 7);
        assert_eq!(merged.owner, "write_file");
        assert_eq!(merged.component, "file.txt");
        assert_eq!(merged.started_at, started);
        assert_eq!(merged.completed_at, "later");
        assert_eq!(merged.compensation_status, "applied");
        assert_eq!(store.for_generation(7).len(), 1);
    }

    #[test]
    fn whole_old_generations_go_first_and_then_the_oldest_of_an_overfull_one() {
        let mut store = ReceiptStore::with_limits(2, 2, None);
        for generation in 1..=3 {
            for index in 0..3 {
                store.record(receipt(
                    &format!("r-{generation}-{index}"),
                    generation,
                    EffectClass::Compensatable,
                ));
            }
        }
        assert_eq!(
            store.generations(),
            2,
            "the ledger holds two generations, so only the oldest went whole"
        );
        assert_eq!(
            store
                .for_generation(3)
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["r-3-1", "r-3-2"],
            "the newest survive an overfull bucket"
        );
        let (receipts, truncated) = store.generation_snapshot(1);
        assert!(receipts.is_empty());
        assert!(truncated, "an evicted generation reads as truncated");
        let (kept, truncated) = store.generation_snapshot(2);
        assert_eq!(kept.len(), 2);
        assert!(truncated, "the trimmed bucket is flagged too");
    }

    #[test]
    fn the_frozen_retention_limits_match_the_contract() {
        assert_eq!(DEFAULT_RECEIPT_GENERATION_LIMIT, 32);
        assert_eq!(DEFAULT_RECEIPT_PER_GENERATION_LIMIT, 256);
    }

    #[test]
    fn the_default_generation_limit_drops_the_oldest_whole_generation() {
        let mut store = ReceiptStore::new();
        for generation in 1..=33 {
            store.record(receipt(
                &format!("g-{generation}"),
                generation,
                EffectClass::Irreversible,
            ));
        }
        assert_eq!(
            store.generations(),
            32,
            "thirty-two generations are retained"
        );
        let (oldest, truncated) = store.generation_snapshot(1);
        assert!(oldest.is_empty());
        assert!(truncated, "the evicted oldest generation reads truncated");
        let (newest, _) = store.generation_snapshot(33);
        assert_eq!(newest.len(), 1);
    }

    #[test]
    fn the_default_per_generation_limit_trims_the_oldest_receipts() {
        let mut store = ReceiptStore::new();
        for index in 0..257 {
            store.record(receipt(&format!("r-{index}"), 4, EffectClass::Irreversible));
        }
        let (receipts, truncated) = store.generation_snapshot(4);
        assert_eq!(
            receipts.len(),
            256,
            "two hundred fifty-six receipts survive"
        );
        assert!(truncated, "the trimmed bucket is flagged truncated");
        assert!(
            receipts.iter().all(|r| r.id != "r-0"),
            "the oldest receipt went"
        );
        assert!(receipts.iter().any(|r| r.id == "r-256"));
    }

    #[test]
    fn an_eviction_hook_sees_what_the_ledger_dropped() {
        let dropped = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&dropped);
        let mut store = ReceiptStore::with_limits(1, 4, None);
        store.on_evict(move |receipt| {
            sink.lock().expect("sink lock").push(receipt.id.clone());
        });
        store.record(receipt("first", 1, EffectClass::Irreversible));
        store.record(receipt("second", 2, EffectClass::Irreversible));
        assert_eq!(
            *dropped.lock().expect("sink lock"),
            vec!["first".to_owned()]
        );
    }

    #[test]
    fn a_truncated_history_refuses_a_clean_rollback_claim() {
        let mut store = ReceiptStore::with_limits(1, 1, None);
        store.record(receipt("a", 1, EffectClass::Compensatable));
        store.record(receipt("b", 1, EffectClass::Compensatable));
        let verdict = store.assess_recoverability(1);
        assert!(!verdict.clean);
        assert!(
            verdict
                .blocking
                .contains(&"receipt-history-truncated".to_owned())
        );
        assert!(
            verdict
                .notes
                .iter()
                .any(|n| n == "receipt history was evicted; clean rollback cannot be proven")
        );
        let json = serde_json::to_string(&verdict).unwrap();
        assert!(json.contains("\"clean\":false"), "{json}");
        assert!(json.contains("\"hasIrreversible\":false"), "{json}");
    }

    #[test]
    fn irreversible_and_uncompensated_effects_answer_differently() {
        let mut store = ReceiptStore::new();
        store.record(receipt("submit", 1, EffectClass::Irreversible));
        store.record(EffectReceipt {
            compensation_status: "failed".into(),
            ..receipt("write", 1, EffectClass::Compensatable)
        });
        store.record(EffectReceipt {
            compensation_status: "prior_truncated".into(),
            ..receipt("big", 1, EffectClass::Compensatable)
        });
        let verdict = store.assess_recoverability(1);
        assert!(!verdict.clean);
        assert!(verdict.has_irreversible);
        assert_eq!(verdict.blocking, vec!["write".to_owned(), "big".to_owned()]);
        assert!(
            verdict
                .notes
                .contains(&"irreversible effect submit cannot be rolled back".to_owned())
        );
        assert!(
            verdict
                .notes
                .contains(&"compensatable effect write not fully compensated".to_owned())
        );

        let mut settled = ReceiptStore::new();
        settled.record(EffectReceipt {
            compensation_status: "applied".into(),
            ..receipt("write", 2, EffectClass::Compensatable)
        });
        let clean = settled.assess_recoverability(2);
        assert!(clean.clean && !clean.has_irreversible);
        assert!(clean.blocking.is_empty() && clean.notes.is_empty());
        assert!(
            settled.assess_recoverability(99).clean,
            "an empty generation is clean"
        );
    }

    #[test]
    fn a_scope_hands_its_receipts_to_the_ledger() {
        let mut scope = EffectScope::new(4);
        scope
            .track(Effect {
                id: "submit".into(),
                owner: "provider".into(),
                component: String::new(),
                class: EffectClass::Irreversible,
                dispose: None,
                compensate: None,
            })
            .unwrap();
        let mut store = ReceiptStore::new();
        store.ingest_scope(&scope);
        let recorded = store.get("submit").expect("the receipt crossed over");
        assert_eq!(recorded.generation, 4);
        assert_eq!(recorded.owner, "provider");
        assert_eq!(recorded.compensation_status, "not_applicable");
    }
}
