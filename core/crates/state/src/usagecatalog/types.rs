//! The rows the projection stores: a receipt of an appended line and the
//! usage that line carries.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::costview::Priced;

/// The receipt a successful JSONL append emits: where the line landed and
/// what it said. The line hash is what makes a replay a no-op.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppendReceipt {
    pub path: String,
    pub day: String,
    pub offset: i64,
    pub length: usize,
    pub line_hash: String,
}

/// One usage record, as the projection stores it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub day: String,
    pub source: String,
    pub model_ref: String,
    pub provider: String,
    pub prompt: i64,
    pub completion: i64,
    pub reasoning: i64,
    pub cache_hit: i64,
    pub cache_miss: i64,
    pub total: i64,
    pub requests: i64,
    pub turns: i64,
    /// Fixed-point money; never a float. An empty currency means the row
    /// carries no price at all, which is not the same as zero.
    pub cost: i64,
    pub cost_currency: String,
    pub cost_estimated: bool,
    /// The row counted usage but its money is unknown, so a total folding it
    /// in is a floor, not a bill.
    pub cost_incomplete: bool,
    /// Why the row is unpriced, in the quote's own vocabulary.
    pub incomplete_reason: String,
    pub billing_mode: String,
    /// Vendor-table amounts by currency, fixed-point.
    pub valuations: BTreeMap<String, i64>,
}

/// One authoritative daily-stats line, as the JSONL spells it.
#[derive(Debug, Default, Deserialize)]
pub struct RawRecord {
    #[serde(default)]
    pub ts: Option<String>,
    #[serde(default, rename = "model")]
    pub model_ref: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub prompt: i64,
    #[serde(default)]
    pub completion: i64,
    #[serde(default)]
    pub reasoning: i64,
    #[serde(default)]
    pub cache_hit: i64,
    #[serde(default)]
    pub cache_miss: i64,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub requests: i64,
    #[serde(default)]
    pub turn: bool,
    #[serde(default)]
    pub cost_amount: String,
    #[serde(default)]
    pub cost_currency: String,
    #[serde(default)]
    pub cost_estimated: bool,
    #[serde(default)]
    pub cost_complete: Option<bool>,
    #[serde(default)]
    pub incomplete_reason: String,
    #[serde(default)]
    pub valuation_cny: String,
    #[serde(default)]
    pub valuation_usd: String,
    #[serde(default)]
    pub billing_mode: String,
}

/// The provider a model reference names: everything before the first slash.
pub fn provider_of(model: &str) -> String {
    match model.find('/') {
        Some(at) if at > 0 => model[..at].to_string(),
        _ => "default".to_string(),
    }
}

/// The entry a daily-stats line records.
pub fn entry_from_raw(day: &str, raw: &RawRecord) -> Entry {
    let turns = i64::from(raw.turn);
    let (reason, incomplete) = super::costview::unpriced_reason(
        raw.cost_complete,
        raw.total,
        &raw.cost_amount,
        &raw.incomplete_reason,
    );
    Entry {
        day: day.to_string(),
        source: raw.source.clone(),
        model_ref: raw.model_ref.clone(),
        provider: provider_of(&raw.model_ref),
        prompt: raw.prompt,
        completion: raw.completion,
        reasoning: raw.reasoning,
        cache_hit: raw.cache_hit,
        cache_miss: raw.cache_miss,
        total: raw.total,
        requests: raw.requests,
        turns,
        ..Entry::default()
    }
    .with_cost(Priced {
        amount: raw.cost_amount.clone(),
        currency: raw.cost_currency.clone(),
        cny: raw.valuation_cny.clone(),
        usd: raw.valuation_usd.clone(),
        estimated: raw.cost_estimated,
        incomplete,
        reason,
        billing_mode: raw.billing_mode.clone(),
    })
}
