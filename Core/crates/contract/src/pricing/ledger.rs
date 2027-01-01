//! The usage ledger (Go `internal/contract/pricing/ledger.go`): one
//! occurrence-time cost fact per model/source/fingerprint/rate-date key, so a
//! model switch or a sub-agent never collapses into a single scalar, plus the
//! aggregates the frontends read off it (Go `quote.go` `AggregateQuotes`).
//!
//! Switching display currency only re-selects valuations already stored; it
//! does not reprice or clear history.

use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use super::amount::{
    Amount, ZERO, add_saturating, format_amount, normalize_currency, parse_amount,
};
use super::quote::{
    AGGREGATE_COMMON_VALUATION, AGGREGATE_CURRENCY_BUCKETS, AGGREGATE_SINGLE_CURRENCY,
    BASIS_IDENTITY, COVERAGE_COMPLETE, COVERAGE_INCOMPLETE, COVERAGE_NONE, COVERAGE_PARTIAL,
    DISPLAY_BUCKETED, DISPLAY_FALLBACK_ORIGINAL, DISPLAY_MATCHED, DISPLAY_UNAVAILABLE,
    RATE_BAND_MIXED, RATE_BAND_OFF_PEAK, RATE_BAND_PEAK, UsageTokens, date_stamp, first_non_empty,
};
use super::{CostQuote, Money, Valuation};

/// The main agent's usage source, the one a session opens on. A quote that
/// names none files under it: the field postdates the ledger.
pub const LEDGER_SOURCE_EXECUTOR: &str = "executor";

/// The reasons a cost fact is incomplete no matter what a display currency
/// does (Go `quoteHasCompleteCostFact`).
const NO_COMPLETE_COST_FACT_REASONS: [&str; 7] = [
    "no_price",
    "missing_price_or_usage",
    "legacy_unrecoverable",
    "legacy_wiped_or_zero",
    "legacy_invalid_amount",
    "mixed_original_currencies",
    "incomplete_cost_fact",
];

/// The usage source a ledger files this quote under.
pub fn ledger_source(quote: &CostQuote) -> String {
    if quote.usage_source.is_empty() {
        LEDGER_SOURCE_EXECUTOR.to_owned()
    } else {
        quote.usage_source.clone()
    }
}

/// The stable aggregation key: the four identities a total must keep apart.
fn ledger_key(
    model_ref: &str,
    usage_source: &str,
    pricing_fingerprint: &str,
    rate_date: &str,
) -> String {
    [
        model_ref.trim(),
        usage_source.trim(),
        pricing_fingerprint.trim(),
        rate_date.trim(),
    ]
    .join("|")
}

/// One occurrence-time cost fact (Go `LedgerEntry`): the merged quote plus
/// the token totals summed under its key.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LedgerEntry {
    pub model_ref: String,
    pub usage_source: String,
    pub pricing_fingerprint: String,
    pub rate_date: String,
    pub quote: CostQuote,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cache_hit_tokens: i64,
    pub cache_miss_tokens: i64,
    /// Prompt the endpoint reported without saying how much was cached. It is
    /// counted as a miss for pricing and kept here so a hit rate can leave it
    /// out instead of being pulled down by it.
    pub cache_unknown_tokens: i64,
    pub request_count: i64,
}

/// The occurrence-time quotes accumulated under their natural key.
#[derive(Debug, Clone, Default)]
pub struct Ledger {
    entries: BTreeMap<String, LedgerEntry>,
}

impl Ledger {
    /// Merges a quote into the ledger under its natural key (Go `Ledger.Add`):
    /// same-currency originals sum, mixed currencies fall into deterministic
    /// per-currency buckets, and once a bucketed entry exists later quotes add
    /// into those buckets so no call is lost.
    pub fn add(&mut self, quote: CostQuote, tokens: &UsageTokens) {
        let quote = normalize_quote(quote);
        let source = ledger_source(&quote);
        let key = ledger_key(
            &quote.model_ref,
            &source,
            &quote.pricing_fingerprint,
            &quote.rate_date,
        );
        let fresh = match self.entries.get_mut(&key) {
            Some(entry) => {
                merge_quote(&mut entry.quote, &quote);
                false
            }
            None => true,
        };
        if fresh {
            self.entries.insert(
                key.clone(),
                LedgerEntry {
                    model_ref: quote.model_ref.clone(),
                    usage_source: source,
                    pricing_fingerprint: quote.pricing_fingerprint.clone(),
                    rate_date: quote.rate_date.clone(),
                    quote,
                    ..LedgerEntry::default()
                },
            );
        }
        let entry = self.entries.get_mut(&key).expect("the key was just set");
        entry.prompt_tokens += tokens.prompt_tokens;
        entry.completion_tokens += tokens.completion_tokens;
        let (hit, miss, unknown) = tokens.cache_split();
        entry.cache_hit_tokens += hit;
        entry.cache_miss_tokens += miss;
        entry.cache_unknown_tokens += unknown;
        entry.request_count += 1;
    }

    /// The entries grouped by the source they were filed under, sources in
    /// name order.
    pub fn entries_by_source(&self) -> BTreeMap<&str, Vec<&LedgerEntry>> {
        let mut grouped: BTreeMap<&str, Vec<&LedgerEntry>> = BTreeMap::new();
        for entry in self.entries.values() {
            grouped
                .entry(entry.usage_source.as_str())
                .or_default()
                .push(entry);
        }
        grouped
    }

    /// The aggregate quote for a display currency (Go `Ledger.Total`), read
    /// without repricing anything.
    pub fn total(&self, display: &str) -> CostQuote {
        if self.entries.is_empty() {
            return aggregate_quotes(&[], display);
        }
        let mut quotes: Vec<&CostQuote> = self.entries.values().map(|e| &e.quote).collect();
        quotes.sort_by(|a, b| {
            let left = format!("{}{}", a.model_ref, a.usage_source);
            let right = format!("{}{}", b.model_ref, b.usage_source);
            left.cmp(&right)
        });
        let owned: Vec<CostQuote> = quotes.into_iter().cloned().collect();
        aggregate_quotes(&owned, display)
    }
}

/// One merge step (Go `Ledger.Add`'s entry arm): the quote facts a second
/// occurrence under the same key folds into the first.
fn merge_quote(into: &mut CostQuote, q: &CostQuote) {
    if !into.original_totals.is_empty() {
        into.original_totals = merge_original_totals(std::mem::take(&mut into.original_totals), q);
        mark_bucketed(into);
    } else {
        let sum = same_currency_sum(&into.original, &q.original);
        match sum {
            Some(total) => into.original = total,
            None => {
                into.original_totals = merge_original_totals(vec![into.original.clone()], q);
                mark_bucketed(into);
            }
        }
    }
    for (code, valuation) in &q.valuations {
        let code = normalize_currency(code);
        if let Some(prev) = into.valuations.get_mut(&code) {
            if let (Some(a), Some(b)) = (
                parse_amount(&prev.money.amount),
                parse_amount(&valuation.money.amount),
            ) {
                prev.money = money_of(add_saturating(a, b), &code);
                if valuation.stale {
                    prev.stale = true;
                }
            }
        } else {
            into.valuations.insert(code, valuation.clone());
        }
    }
    if q.estimated {
        into.estimated = true;
    }
    if !q.complete {
        into.display_complete = false;
        into.complete = false;
        if into.incomplete_reason.is_empty() {
            into.incomplete_reason = q.incomplete_reason.clone();
        }
    }
    into.coverage = fold_coverage(&into.coverage, &q.coverage);
    into.cost_complete = into.coverage == COVERAGE_COMPLETE;
    if into.display_status != DISPLAY_BUCKETED {
        into.display_status = q.display_status.clone();
    }
}

/// A total that can no longer be one number: the flags every reader needs to
/// draw the buckets instead (Go `Ledger.Add`'s mismatch arm).
fn mark_bucketed(into: &mut CostQuote) {
    into.display_complete = false;
    into.complete = false;
    into.display_status = DISPLAY_BUCKETED.to_owned();
    into.aggregate_mode = AGGREGATE_CURRENCY_BUCKETS.to_owned();
    into.incomplete_reason = "mixed_original_currencies".to_owned();
}

/// Sums two originals that name the same currency; anything else is a
/// currency-mismatch the caller buckets. An unparseable amount is a mismatch
/// too: a missing total beats a wrong one.
fn same_currency_sum(a: &Money, b: &Money) -> Option<Money> {
    if normalize_currency(&a.currency) != normalize_currency(&b.currency) {
        return None;
    }
    match (parse_amount(&a.amount), parse_amount(&b.amount)) {
        (Some(left), Some(right)) => Some(money_of(add_saturating(left, right), &a.currency)),
        _ => None,
    }
}

/// Per-currency totals over the stored originals plus the new quote's, codes
/// sorted (Go `mergeOriginalTotals`).
fn merge_original_totals(existing: Vec<Money>, q: &CostQuote) -> Vec<Money> {
    let mut amounts: BTreeMap<String, Amount> = BTreeMap::new();
    let mut add = |m: &Money| {
        let currency = normalize_currency(&m.currency);
        if currency.is_empty() {
            return;
        }
        let value = parse_amount(&m.amount).unwrap_or(ZERO);
        let total = add_saturating(*amounts.get(&currency).unwrap_or(&ZERO), value);
        amounts.insert(currency, total);
    };
    for m in &existing {
        add(m);
    }
    if !q.original_totals.is_empty() {
        for m in &q.original_totals {
            add(m);
        }
    } else {
        add(&q.original);
    }
    amounts
        .into_iter()
        .map(|(code, value)| money_of(value, &code))
        .collect()
}

/// Combines occurrence-time quotes into a session/run total. Every entry must
/// have the requested valuation; partial totals stay unavailable.
pub fn aggregate_quotes(quotes: &[CostQuote], display: &str) -> CostQuote {
    if quotes.is_empty() {
        return empty_aggregate(&normalize_currency(display));
    }
    let mut accumulator = Accumulator::new(display);
    for quote in quotes {
        accumulator.add(quote.clone());
    }
    accumulator.finish()
}

/// What a ledger with no usage answers: the zero quote that says so (Go
/// `emptyAggregate`) — a session that has not spent yet is not a session
/// whose price is unknown.
pub fn empty_aggregate(display: &str) -> CostQuote {
    CostQuote {
        original: money_of(ZERO, display),
        estimated: true,
        complete: false,
        coverage: COVERAGE_NONE.to_owned(),
        display_status: DISPLAY_UNAVAILABLE.to_owned(),
        aggregate_mode: AGGREGATE_SINGLE_CURRENCY.to_owned(),
        incomplete_reason: "no_usage".to_owned(),
        ..CostQuote::default()
    }
}

/// Go `quoteAccumulator`.
struct Accumulator {
    out: CostQuote,
    display: String,
    totals: BTreeMap<String, Amount>,
    original_currency: String,
    original_total: Amount,
    original_totals: BTreeMap<String, Amount>,
    original_complete: bool,
    coverage: String,
    display_complete: bool,
    modes: BTreeSet<String>,
    rate_bands: BTreeSet<String>,
    unbanded: bool,
}

impl Accumulator {
    fn new(display: &str) -> Self {
        Self {
            out: CostQuote {
                estimated: true,
                ..CostQuote::default()
            },
            display: normalize_currency(display),
            totals: BTreeMap::new(),
            original_currency: String::new(),
            original_total: ZERO,
            original_totals: BTreeMap::new(),
            original_complete: true,
            coverage: COVERAGE_NONE.to_owned(),
            display_complete: true,
            modes: BTreeSet::new(),
            rate_bands: BTreeSet::new(),
            unbanded: false,
        }
    }

    fn add(&mut self, quote: CostQuote) {
        let quote = normalize_quote(quote);
        self.coverage = fold_coverage(&self.coverage, &quote.coverage);
        if quote.coverage != COVERAGE_COMPLETE && self.out.incomplete_reason.is_empty() {
            self.out.incomplete_reason = quote.incomplete_reason.clone();
        }
        self.out.legacy_estimate = self.out.legacy_estimate || quote.legacy_estimate;
        if !quote.billing_mode.is_empty() {
            self.modes.insert(quote.billing_mode.clone());
        }
        self.add_rate_band(&quote.rate_band);
        if quote.rate_date > self.out.rate_date {
            self.out.rate_date = quote.rate_date.clone();
        }
        let original_currency = normalize_currency(&quote.original.currency);
        if !quote.original_totals.is_empty() {
            for original in &quote.original_totals {
                let currency = normalize_currency(&original.currency);
                self.add_original(original, &currency);
            }
        } else {
            self.add_original(&quote.original, &original_currency);
        }
        if !self.display.is_empty() {
            let found = quote.valuations.contains_key(&self.display);
            self.display_complete =
                self.display_complete && (found || original_currency == self.display);
        }
        let mut original_included = false;
        for (code, valuation) in &quote.valuations {
            let code = normalize_currency(code);
            if code == original_currency {
                original_included = true;
            }
            self.add_valuation(&code, valuation);
        }
        if !original_currency.is_empty() && !original_included {
            self.add_valuation(
                &original_currency,
                &Valuation {
                    money: quote.original.clone(),
                    basis: BASIS_IDENTITY.to_owned(),
                    source: "aggregate".to_owned(),
                    as_of: today(),
                    ..Valuation::default()
                },
            );
        }
    }

    /// `mixed` folds into both its arms: an aggregate over peak and off-peak
    /// calls answers mixed only when both bands actually arrived.
    fn add_rate_band(&mut self, band: &str) {
        match band {
            RATE_BAND_PEAK | RATE_BAND_OFF_PEAK => {
                self.rate_bands.insert(band.to_owned());
            }
            RATE_BAND_MIXED => {
                self.rate_bands.insert(RATE_BAND_PEAK.to_owned());
                self.rate_bands.insert(RATE_BAND_OFF_PEAK.to_owned());
            }
            _ => self.unbanded = true,
        }
    }

    fn rate_band(&self) -> String {
        if self.unbanded {
            return String::new();
        }
        match self.rate_bands.len() {
            1 => self.rate_bands.iter().next().cloned().unwrap_or_default(),
            2 => RATE_BAND_MIXED.to_owned(),
            _ => String::new(),
        }
    }

    fn add_original(&mut self, original: &Money, currency: &str) {
        if !currency.is_empty() {
            let value = parse_amount(&original.amount).unwrap_or(ZERO);
            let total = add_saturating(*self.original_totals.get(currency).unwrap_or(&ZERO), value);
            self.original_totals.insert(currency.to_owned(), total);
        }
        if self.original_currency.is_empty() {
            self.original_currency = currency.to_owned();
            self.original_total = parse_amount(&original.amount).unwrap_or(ZERO);
            return;
        }
        if currency != self.original_currency {
            self.original_complete = false;
            return;
        }
        let value = parse_amount(&original.amount).unwrap_or(ZERO);
        self.original_total = add_saturating(self.original_total, value);
    }

    fn add_valuation(&mut self, code: &str, valuation: &Valuation) {
        if code.is_empty() {
            return;
        }
        let value = parse_amount(&valuation.money.amount).unwrap_or(ZERO);
        let total = add_saturating(*self.totals.get(code).unwrap_or(&ZERO), value);
        self.totals.insert(code.to_owned(), total);
        let mut current = self
            .out
            .valuations
            .get(code)
            .cloned()
            .unwrap_or_else(|| valuation.clone());
        current.money = money_of(total, code);
        current.stale = current.stale || valuation.stale;
        self.out.valuations.insert(code.to_owned(), current);
    }

    /// Reads the accumulated coverage rather than tracking the same fact a
    /// second time: two answers to one question drift.
    fn cost_facts_complete(&self) -> bool {
        self.coverage == COVERAGE_COMPLETE
    }

    /// The identity-basis valuation the original total synthesizes when the
    /// quotes carried none for their own currency.
    fn sync_original_valuation(&mut self) {
        let currency = self.original_currency.clone();
        let mut valuation = self
            .out
            .valuations
            .get(&currency)
            .cloned()
            .unwrap_or_else(|| Valuation {
                basis: BASIS_IDENTITY.to_owned(),
                source: "aggregate".to_owned(),
                as_of: today(),
                ..Valuation::default()
            });
        valuation.money = self.out.original.clone();
        self.out.valuations.insert(currency, valuation);
    }

    fn finish(mut self) -> CostQuote {
        self.out.coverage = self.coverage.clone();
        self.out.cost_complete = self.cost_facts_complete();
        if self.original_complete && !self.original_currency.is_empty() {
            self.out.original = money_of(self.original_total, &self.original_currency);
            self.sync_original_valuation();
        } else {
            self.out.original = Money {
                amount: "0".to_owned(),
                currency: String::new(),
            };
        }
        if self.original_totals.len() > 1 {
            self.out.original_totals = self
                .original_totals
                .iter()
                .map(|(code, value)| money_of(*value, code))
                .collect();
        }
        self.out.rate_band = self.rate_band();
        if self.modes.len() == 1 {
            self.out.billing_mode = self.modes.iter().next().cloned().unwrap_or_default();
        }
        if self.display.is_empty() && self.original_complete && self.cost_facts_complete() {
            self.out.selected = Some(self.out.original.clone());
            self.out.display_complete = true;
            self.out.complete = true;
            self.out.display_status = DISPLAY_MATCHED.to_owned();
            self.out.aggregate_mode = AGGREGATE_SINGLE_CURRENCY.to_owned();
            return self.out;
        }
        if let Some(valuation) = self.out.valuations.get(&self.display).cloned()
            && self.display_complete
            && self.cost_facts_complete()
        {
            self.out.selected = Some(valuation.money);
            self.out.display_complete = true;
            self.out.complete = true;
            self.out.display_status = DISPLAY_MATCHED.to_owned();
            self.out.aggregate_mode = if self.original_totals.len() > 1 {
                AGGREGATE_COMMON_VALUATION.to_owned()
            } else {
                AGGREGATE_SINGLE_CURRENCY.to_owned()
            };
            return self.out;
        }
        self.out.display_complete = false;
        self.out.complete = false;
        if !self.cost_facts_complete() {
            self.out.display_status = DISPLAY_UNAVAILABLE.to_owned();
            self.out.incomplete_reason =
                first_non_empty(&self.out.incomplete_reason, "incomplete_cost_fact");
        } else if self.original_complete && !self.original_currency.is_empty() {
            self.out.selected = Some(self.out.original.clone());
            self.out.display_status = DISPLAY_FALLBACK_ORIGINAL.to_owned();
            self.out.aggregate_mode = AGGREGATE_SINGLE_CURRENCY.to_owned();
            self.out.incomplete_reason =
                first_non_empty(&self.out.incomplete_reason, "display_unavailable");
        } else {
            self.out.display_status = DISPLAY_BUCKETED.to_owned();
            self.out.aggregate_mode = AGGREGATE_CURRENCY_BUCKETS.to_owned();
            self.out.incomplete_reason =
                first_non_empty(&self.out.incomplete_reason, "currency_buckets");
        }
        self.out
    }
}

/// Fills the fields introduced after the first CostQuote wire shape (Go
/// `NormalizeQuote`), so old telemetry stays safe without inventing an amount.
pub fn normalize_quote(mut quote: CostQuote) -> CostQuote {
    if !quote.cost_complete && !quote.display_complete && quote.complete {
        quote.cost_complete = true;
        quote.display_complete = true;
    }
    if !matches!(
        quote.display_status.as_str(),
        DISPLAY_MATCHED | DISPLAY_FALLBACK_ORIGINAL | DISPLAY_BUCKETED | DISPLAY_UNAVAILABLE
    ) {
        quote.display_status = String::new();
    }
    if !matches!(
        quote.rate_band.as_str(),
        RATE_BAND_PEAK | RATE_BAND_OFF_PEAK | RATE_BAND_MIXED
    ) {
        quote.rate_band = String::new();
    }
    if !matches!(
        quote.aggregate_mode.as_str(),
        AGGREGATE_SINGLE_CURRENCY | AGGREGATE_COMMON_VALUATION | AGGREGATE_CURRENCY_BUCKETS
    ) {
        quote.aggregate_mode = String::new();
    }
    if quote.display_status.is_empty() {
        quote.display_status = if quote.complete {
            DISPLAY_MATCHED.to_owned()
        } else if !quote.original.currency.is_empty()
            && !quote.original.amount.is_empty()
            && quote.incomplete_reason != "no_price"
        {
            DISPLAY_FALLBACK_ORIGINAL.to_owned()
        } else {
            DISPLAY_UNAVAILABLE.to_owned()
        };
    }
    if quote.aggregate_mode.is_empty() {
        quote.aggregate_mode = if quote.original_totals.len() > 1 {
            AGGREGATE_CURRENCY_BUCKETS.to_owned()
        } else if quote.selected.is_some() {
            AGGREGATE_SINGLE_CURRENCY.to_owned()
        } else {
            String::new()
        };
    }
    if !valid_coverage(&quote.coverage) {
        quote.coverage = if quote_has_complete_cost_fact(&quote) {
            COVERAGE_COMPLETE.to_owned()
        } else {
            COVERAGE_INCOMPLETE.to_owned()
        };
    }
    quote.complete = quote.display_complete;
    quote
}

/// Separates a known original-currency charge from a display-only failure: an
/// exact original total must not be poisoned by a missing valuation.
fn quote_has_complete_cost_fact(quote: &CostQuote) -> bool {
    if quote.cost_complete {
        return true;
    }
    if NO_COMPLETE_COST_FACT_REASONS.contains(&quote.incomplete_reason.as_str()) {
        return false;
    }
    if quote.complete {
        return true;
    }
    let currency = normalize_currency(&quote.original.currency);
    if currency.is_empty() {
        return false;
    }
    match quote.valuations.get(&currency) {
        Some(valuation) => normalize_currency(&valuation.money.currency) == currency,
        None => false,
    }
}

/// Whether c is one of the four coverage identities.
pub fn valid_coverage(c: &str) -> bool {
    matches!(
        c,
        COVERAGE_COMPLETE | COVERAGE_PARTIAL | COVERAGE_INCOMPLETE | COVERAGE_NONE
    )
}

/// The join over complete and incomplete, none as the identity and partial as
/// the top: order cannot reach the answer (Go `FoldCoverage`).
pub fn fold_coverage(a: &str, b: &str) -> String {
    let a = coverage_or_none(a);
    let b = coverage_or_none(b);
    if a == COVERAGE_NONE {
        b
    } else if b == COVERAGE_NONE || a == b {
        a
    } else {
        COVERAGE_PARTIAL.to_owned()
    }
}

fn coverage_or_none(c: &str) -> String {
    if valid_coverage(c) {
        c.to_owned()
    } else {
        COVERAGE_NONE.to_owned()
    }
}

fn money_of(value: Amount, currency: &str) -> Money {
    Money {
        amount: format_amount(value),
        currency: currency.to_owned(),
    }
}

fn today() -> String {
    date_stamp(SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quote(amount: &str, currency: &str, model_ref: &str, source: &str) -> CostQuote {
        CostQuote {
            original: Money {
                amount: amount.to_owned(),
                currency: currency.to_owned(),
            },
            estimated: false,
            complete: true,
            coverage: COVERAGE_COMPLETE.to_owned(),
            display_status: DISPLAY_MATCHED.to_owned(),
            model_ref: model_ref.to_owned(),
            usage_source: source.to_owned(),
            ..CostQuote::default()
        }
    }

    fn tokens(prompt: i64, completion: i64, hit: i64, miss: i64) -> UsageTokens {
        UsageTokens {
            prompt_tokens: prompt,
            completion_tokens: completion,
            cache_hit_tokens: hit,
            cache_miss_tokens: miss,
            ..UsageTokens::default()
        }
    }

    // The key keeps a model switch and a sub-agent apart: two models on one
    // source are two entries, and neither total reads as the other's.
    #[test]
    fn a_model_switch_stays_two_entries() {
        let mut ledger = Ledger::default();
        ledger.add(
            quote("1", "USD", "openai/gpt-6", "executor"),
            &tokens(100, 10, 60, 40),
        );
        ledger.add(
            quote("2", "USD", "openai/gpt-5.6", "executor"),
            &tokens(200, 20, 80, 120),
        );
        let grouped = ledger.entries_by_source();
        assert_eq!(grouped.get("executor").map(|rows| rows.len()), Some(2));
        let total = ledger.total("");
        assert_eq!(total.original.amount, "3", "{total:?}");
    }

    // Two quotes under one key with the same currency sum their original and
    // their valuations; the request count is the number of occurrences.
    #[test]
    fn same_currency_occurrences_sum_into_one_entry() {
        let mut ledger = Ledger::default();
        let mut priced = quote("1.5", "USD", "openai/gpt-6", "executor");
        priced.valuations.insert(
            "USD".to_owned(),
            Valuation {
                money: Money {
                    amount: "1.5".to_owned(),
                    currency: "USD".to_owned(),
                },
                basis: BASIS_IDENTITY.to_owned(),
                ..Valuation::default()
            },
        );
        ledger.add(priced.clone(), &tokens(100, 10, 60, 40));
        ledger.add(priced, &tokens(50, 5, 30, 20));
        let rows = ledger.entries_by_source();
        let row = rows
            .get("executor")
            .and_then(|rows| rows.first())
            .expect("one row");
        assert_eq!(row.request_count, 2);
        assert_eq!(row.prompt_tokens, 150);
        assert_eq!(row.quote.original.amount, "3");
        assert_eq!(
            row.quote.valuations.get("USD").expect("usd").money.amount,
            "3"
        );
    }

    // Mixed currencies cannot be one number: the entry falls into per-currency
    // buckets and says so, rather than dropping a currency or summing across.
    #[test]
    fn mixed_currencies_bucket_the_entry() {
        let mut ledger = Ledger::default();
        ledger.add(
            quote("1", "USD", "openai/gpt-6", "executor"),
            &tokens(100, 10, 0, 100),
        );
        ledger.add(
            quote("2", "CNY", "openai/gpt-6", "executor"),
            &tokens(100, 10, 0, 100),
        );
        let row = ledger
            .entries_by_source()
            .get("executor")
            .and_then(|rows| rows.first())
            .copied()
            .expect("one row")
            .clone();
        assert_eq!(row.quote.original_totals.len(), 2);
        assert_eq!(row.quote.display_status, DISPLAY_BUCKETED);
        assert_eq!(row.quote.incomplete_reason, "mixed_original_currencies");
        assert_eq!(row.quote.aggregate_mode, AGGREGATE_CURRENCY_BUCKETS);
        assert!(!row.quote.complete);
    }

    // A quote that names no usage source is the executor's: the field
    // postdates the ledger.
    #[test]
    fn a_quote_without_a_source_files_under_the_executor() {
        let mut ledger = Ledger::default();
        let silent = CostQuote {
            model_ref: "openai/gpt-6".to_owned(),
            ..quote("1", "USD", "openai/gpt-6", "")
        };
        assert_eq!(ledger_source(&silent), LEDGER_SOURCE_EXECUTOR);
        ledger.add(silent, &tokens(100, 10, 0, 100));
        assert!(ledger.entries_by_source().contains_key("executor"));
    }

    // The zero ledger answers the zero quote that says so: unpriced so far is
    // not unknown pricing.
    #[test]
    fn an_empty_aggregate_names_no_usage() {
        let total = aggregate_quotes(&[], "");
        assert_eq!(total.incomplete_reason, "no_usage");
        assert_eq!(total.display_status, DISPLAY_UNAVAILABLE);
        assert_eq!(total.coverage, COVERAGE_NONE);
        assert_eq!(total.original.amount, "0");
        assert!(total.estimated);
        assert!(!total.complete);
    }

    // A display currency no quote carries keeps the aggregate from claiming a
    // matched display: the original still answers, marked as a fallback.
    #[test]
    fn a_missing_display_valuation_falls_back_to_the_original() {
        let total = aggregate_quotes(&[quote("1.25", "USD", "openai/gpt-6", "executor")], "EUR");
        assert_eq!(total.original.amount, "1.25");
        assert_eq!(total.display_status, DISPLAY_FALLBACK_ORIGINAL);
        assert_eq!(total.incomplete_reason, "display_unavailable");
        assert!(!total.complete);
        let selected = total.selected.expect("the original is selected");
        assert_eq!(selected.currency, "USD");
    }

    // Coverage folds across the aggregate: one unpriced call makes the whole
    // total's cost facts incomplete, and no quote can fold it back.
    #[test]
    fn one_unpriced_call_makes_the_aggregate_incomplete() {
        let priced = quote("1", "USD", "openai/gpt-6", "executor");
        let mut unpriced = quote("0", "USD", "openai/gpt-5.6", "executor");
        unpriced.coverage = COVERAGE_INCOMPLETE.to_owned();
        unpriced.complete = false;
        unpriced.incomplete_reason = "no_price".to_owned();
        let total = aggregate_quotes(&[priced, unpriced], "");
        assert_eq!(total.coverage, COVERAGE_PARTIAL);
        assert_eq!(total.display_status, DISPLAY_UNAVAILABLE);
        // The reason travels with the quote that carried it; the generic
        // incomplete_cost_fact is the arm for a quote that named none.
        assert_eq!(total.incomplete_reason, "no_price");
    }
}
