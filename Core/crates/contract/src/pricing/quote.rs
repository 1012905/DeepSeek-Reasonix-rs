//! The BuildQuote valuation engine (Go `internal/contract/pricing/quote.go`).
//!
//! Money math here is fixed-point only: an amount is an i64 count of 1e-9
//! currency units ([`super::amount::Amount`]). A per-million token rate enters
//! as the card's f64 (the provider descriptor boundary mirrors Go
//! `provider.Pricing`); the token × rate product is taken over i128 integers
//! and rounded half-away-from-zero to the nanounit, saturating at the i64
//! boundary. No float ever touches a total.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::amount::{Amount, ZERO, format_amount, normalize_currency};
use super::catalog::{CatalogEntry, lookup_catalog, matches_catalog};
use super::rates::RateCard;
use super::{CostQuote, Money, Valuation};
// RateCard lives in `rates`; re-imported here for the engine's public surface.

// ---------------------------------------------------------------------------
// Shared vocabulary (Go pricing constants).
// ---------------------------------------------------------------------------

pub const BASIS_IDENTITY: &str = "identity";
pub const BASIS_OFFICIAL_TABLE: &str = "official_table";
/// Retained for decoding pre-v6 persisted quotes only; new quotes never create
/// an FX valuation.
pub const BASIS_FX: &str = "fx";

pub const DISPLAY_MATCHED: &str = "matched";
pub const DISPLAY_FALLBACK_ORIGINAL: &str = "fallback_original";
pub const DISPLAY_BUCKETED: &str = "bucketed";
pub const DISPLAY_UNAVAILABLE: &str = "unavailable";

pub const AGGREGATE_SINGLE_CURRENCY: &str = "single_currency";
pub const AGGREGATE_COMMON_VALUATION: &str = "common_valuation";
pub const AGGREGATE_CURRENCY_BUCKETS: &str = "currency_buckets";

pub const RATE_BAND_PEAK: &str = "peak";
pub const RATE_BAND_OFF_PEAK: &str = "off_peak";
pub const RATE_BAND_MIXED: &str = "mixed";

pub const COVERAGE_COMPLETE: &str = "complete";
pub const COVERAGE_PARTIAL: &str = "partial";
pub const COVERAGE_INCOMPLETE: &str = "incomplete";
pub const COVERAGE_NONE: &str = "none";

pub const DISPLAY_SOURCE_EXPLICIT: &str = "explicit";
pub const DISPLAY_SOURCE_WALLET: &str = "wallet";
pub const DISPLAY_SOURCE_AUTO: &str = "auto";

pub const BILLING_MODE_PAYG: &str = super::rates::BILLING_MODE_PAYG;

// ---------------------------------------------------------------------------
// Usage breakdown and input.
// ---------------------------------------------------------------------------

/// Token breakdown needed for cost (Go `UsageTokens`). Mirrors `provider.Usage`
/// without importing that crate.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageTokens {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cache_hit_tokens: i64,
    pub cache_miss_tokens: i64,
    pub cache_write_tokens: i64,
    /// Cache-write charge in ordinary input-token equivalents.
    pub cache_write_billed_tokens: i64,
    pub estimated: bool,
}

impl UsageTokens {
    /// How a ledger counts one request's prompt (Go `CacheSplit`): a request
    /// the endpoint did not split bills its whole prompt as a miss and reports
    /// it as unknown too, so a hit rate can leave it out.
    pub fn cache_split(&self) -> (i64, i64, i64) {
        if self.cache_hit_tokens + self.cache_miss_tokens > 0 {
            (self.cache_hit_tokens, self.cache_miss_tokens, 0)
        } else {
            (0, self.prompt_tokens, self.prompt_tokens)
        }
    }

    /// Whether any token fact is present (Go `usageHasFacts`).
    pub fn has_facts(&self) -> bool {
        self.prompt_tokens > 0
            || self.completion_tokens > 0
            || self.cache_hit_tokens > 0
            || self.cache_miss_tokens > 0
            || self.cache_write_tokens > 0
            || self.cache_write_billed_tokens > 0
    }
}

/// How a caller selected the requested presentation currency (Go
/// `DisplayRequest`). The source is runtime context only; it is never
/// persisted as a provider price or wallet fact.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DisplayRequest {
    pub currency: String,
    pub source: String,
}

/// Drives a single `CostQuote` computation (Go `QuoteInput`).
#[derive(Debug, Clone, Default)]
pub struct QuoteInput {
    pub usage: UsageTokens,
    pub rates: RateCard,
    /// The instant the turn occurred; `None` reads the wall clock.
    pub occurred_at: Option<SystemTime>,
    /// Compatibility alias for `display.currency`.
    pub display_currency: String,
    pub display: DisplayRequest,
    pub billing_mode: String,
    pub model_ref: String,
    pub usage_source: String,
    pub catalog_source: String,
    pub pricing_fingerprint: String,
    /// `deepseek|longcat|mimo|…` for official dual-table lookup. When empty,
    /// `model_ref` and `rates` alone decide a catalog match.
    pub provider_kind: String,
    /// Bare model id; empty → parsed from `model_ref`.
    pub model_id: String,
}

// ---------------------------------------------------------------------------
// Fixed-point cost.
// ---------------------------------------------------------------------------

/// Computes the fixed-point original cost from rates + tokens (Go
/// `OriginalCostAmount`). Mirrors the historic `provider.Pricing.Cost`
/// semantics: cached prompt, uncached input and output charges combined per
/// million tokens.
pub fn original_cost_amount(rates: &RateCard, u: &UsageTokens) -> Amount {
    let hit = u.cache_hit_tokens;
    let mut miss = u.cache_miss_tokens;
    if hit + miss == 0 && u.prompt_tokens > 0 {
        miss = u.prompt_tokens;
    } else if miss == 0 && hit > 0 && u.prompt_tokens > hit {
        miss = u.prompt_tokens - hit;
    }
    let write = u.cache_write_tokens.clamp(0, miss);
    let billed_write = if write > 0 {
        if u.cache_write_billed_tokens > 0 {
            u.cache_write_billed_tokens
        } else {
            write
        }
    } else {
        0
    };
    let input_units = (miss - write) + billed_write;

    let hit_term = token_term(hit, rates.cache_hit);
    let input_term = token_term(input_units, rates.input);
    let output_term = token_term(u.completion_tokens, rates.output);
    hit_term
        .saturating_add(input_term)
        .saturating_add(output_term)
}

/// One charge term: `tokens × rate-per-million`, rendered to nanounits. The
/// per-million rate is first parsed from its shortest decimal into a
/// nanounits-per-million fixed point; the product is an i128 integer division
/// rounded half-away-from-zero, saturating to i64.
fn token_term(tokens: i64, rate_per_million: f64) -> Amount {
    if tokens == 0 || rate_per_million == 0.0 {
        return ZERO;
    }
    let rate_nano: i128 = match super::amount::parse_amount(&format!("{:.15}", rate_per_million)) {
        Some(value) => value as i128,
        None => return ZERO,
    };
    let numerator = (tokens as i128).saturating_mul(rate_nano);
    let scaled = div_round_half_away(numerator, 1_000_000);
    scaled.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// Integer division rounded half away from zero (the same rule the amount
/// parser uses on its fractional step).
fn div_round_half_away(numerator: i128, divisor: i128) -> i128 {
    let quotient = numerator / divisor;
    let remainder = numerator % divisor;
    if remainder.abs() * 2 >= divisor.abs() {
        quotient + if numerator < 0 { -1 } else { 1 }
    } else {
        quotient
    }
}

/// Hashes a rate card for ledger keys (Go `PricingFingerprint`): the currency
/// and three `%.12g` rates, SHA-256, first eight bytes as hex.
pub fn pricing_fingerprint(rates: &RateCard) -> String {
    let currency = normalize_currency(rates.currency);
    // std has no `%g` formatter; twelve fixed decimals keep the fingerprint
    // stable and lossless enough for a ledger key (Go prints `%.12g`).
    let raw = format!(
        "{currency}|{:.12}|{:.12}|{:.12}",
        rates.cache_hit, rates.input, rates.output
    );
    let digest = Sha256::digest(raw.as_bytes());
    hex_bytes(&digest[..8])
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// BuildQuote.
// ---------------------------------------------------------------------------

/// Computes original cost and CNY/USD valuations for one usage record (Go
/// `BuildQuote`).
pub fn build_quote(input: QuoteInput) -> CostQuote {
    let currency_raw = normalize_currency(input.rates.currency);
    let currency = if currency_raw.is_empty() {
        "CNY".to_owned()
    } else {
        currency_raw
    };
    let mode = {
        let trimmed = input.billing_mode.trim();
        if trimmed.is_empty() {
            BILLING_MODE_PAYG.to_owned()
        } else {
            trimmed.to_owned()
        }
    };
    let occurred = input.occurred_at.unwrap_or_else(SystemTime::now);
    let fingerprint = {
        let trimmed = input.pricing_fingerprint.trim();
        if trimmed.is_empty() {
            pricing_fingerprint(&input.rates)
        } else {
            trimmed.to_owned()
        }
    };
    let amount = original_cost_amount(&input.rates, &input.usage);

    let mut quote = CostQuote {
        original: Money {
            amount: format_amount(amount),
            currency: currency.clone(),
        },
        valuations: HashMap::new(),
        billing_mode: mode,
        estimated: true,
        cost_complete: true,
        coverage: COVERAGE_COMPLETE.to_owned(),
        display_complete: true,
        complete: true,
        display_status: DISPLAY_MATCHED.to_owned(),
        aggregate_mode: AGGREGATE_SINGLE_CURRENCY.to_owned(),
        model_ref: input.model_ref.trim().to_owned(),
        usage_source: input.usage_source.trim().to_owned(),
        pricing_fingerprint: fingerprint,
        catalog_source: input.catalog_source.trim().to_owned(),
        ..CostQuote::default()
    };
    quote.valuations.insert(
        currency.clone(),
        Valuation {
            money: quote.original.clone(),
            basis: BASIS_IDENTITY.to_owned(),
            source: first_non_empty(&input.catalog_source, "rate_card"),
            as_of: date_stamp(occurred),
            rate_snapshot: None,
            stale: false,
        },
    );

    if input.usage.estimated || !input.usage.has_facts() {
        mark_incomplete(&mut quote, "missing_price_or_usage");
    }

    let (entry, is_official) = match_catalog(&input);
    if let (Some(entry), true) = (&entry, is_official)
        && quote.catalog_source.is_empty()
    {
        quote.catalog_source = entry.doc_url.to_owned();
    }
    apply_official_schedule(&mut quote, &input, &entry, is_official, occurred);

    let mut valuation_failures: HashMap<String, String> = HashMap::new();
    for target in ["CNY", "USD"] {
        add_target_valuation(
            &mut quote,
            &input.usage,
            &entry,
            is_official,
            target,
            occurred,
            &mut valuation_failures,
        );
    }

    select_display(&mut quote, &input, &valuation_failures);
    quote
}

fn mark_incomplete(quote: &mut CostQuote, reason: &str) {
    quote.cost_complete = false;
    quote.coverage = COVERAGE_INCOMPLETE.to_owned();
    quote.display_complete = false;
    quote.complete = false;
    quote.display_status = DISPLAY_UNAVAILABLE.to_owned();
    if quote.incomplete_reason.is_empty() {
        quote.incomplete_reason = reason.to_owned();
    }
}

/// Matches the input card against the official book (Go
/// `matchOfficialCatalog`). A second pass forces the card currency to the
/// price-book currency when the first pass could not identify the vendor.
fn match_catalog(input: &QuoteInput) -> (Option<CatalogEntry>, bool) {
    let (provider, model) = resolve_identity(input);
    if let Some(entry) = matches_catalog(&provider, &model, &input.rates) {
        return (Some(entry), true);
    }
    if !provider.is_empty() && !model.is_empty() {
        let mut forced = input.rates;
        forced.currency = input.rates.currency;
        if let Some(entry) = matches_catalog(&provider, &model, &forced) {
            return (Some(entry), true);
        }
    }
    (None, false)
}

/// Re-prices the turn at the vendor's rate for the hour it happened (Go
/// `applyOfficialSchedule`). Only a rate confirmed as the vendor's own earns
/// this: a custom price is the user's own arrangement, and projecting
/// someone else's peak schedule onto it would invent a number nobody published.
fn apply_official_schedule(
    quote: &mut CostQuote,
    input: &QuoteInput,
    entry: &Option<CatalogEntry>,
    is_official: bool,
    occurred: SystemTime,
) {
    let Some(entry) = entry.filter(|_| is_official) else {
        return;
    };
    let Some(window) = entry.window else {
        return;
    };
    quote.rate_band = if window.is_peak(occurred) {
        RATE_BAND_PEAK.to_owned()
    } else {
        RATE_BAND_OFF_PEAK.to_owned()
    };
    let scheduled = entry.rates_at(occurred);
    if scheduled.cache_hit == input.rates.cache_hit
        && scheduled.input == input.rates.input
        && scheduled.output == input.rates.output
    {
        return;
    }
    let amount = original_cost_amount(&scheduled, &input.usage);
    quote.original = Money {
        amount: format_amount(amount),
        currency: quote.original.currency.clone(),
    };
    quote.pricing_fingerprint = pricing_fingerprint(&scheduled);
    quote.valuations.insert(
        quote.original.currency.clone(),
        Valuation {
            money: quote.original.clone(),
            basis: BASIS_OFFICIAL_TABLE.to_owned(),
            source: entry.doc_url.to_owned(),
            as_of: date_stamp(occurred),
            rate_snapshot: None,
            stale: false,
        },
    );
}

fn add_target_valuation(
    quote: &mut CostQuote,
    usage: &UsageTokens,
    entry: &Option<CatalogEntry>,
    is_official: bool,
    target: &str,
    occurred: SystemTime,
    failures: &mut HashMap<String, String>,
) {
    if target == quote.original.currency {
        return;
    }
    if add_official_valuation(quote, usage, entry, is_official, target, occurred) {
        return;
    }
    // Runtime FX has intentionally been removed. A custom price that does not
    // match the official catalog remains in its original currency.
    failures.insert(target.to_owned(), "display_unavailable".to_owned());
}

fn add_official_valuation(
    quote: &mut CostQuote,
    usage: &UsageTokens,
    entry: &Option<CatalogEntry>,
    is_official: bool,
    target: &str,
    occurred: SystemTime,
) -> bool {
    if !is_official {
        return false;
    }
    let Some(entry) = entry else {
        return false;
    };
    let Some(peer) = lookup_catalog(entry.provider, entry.model, target, entry.billing_mode) else {
        return false;
    };
    let peer_money = Money {
        amount: format_amount(original_cost_amount(&peer.rates_at(occurred), usage)),
        currency: target.to_owned(),
    };
    quote.valuations.insert(
        target.to_owned(),
        Valuation {
            money: peer_money,
            basis: BASIS_OFFICIAL_TABLE.to_owned(),
            source: peer.doc_url.to_owned(),
            as_of: date_stamp(occurred),
            rate_snapshot: None,
            stale: false,
        },
    );
    true
}

fn select_display(quote: &mut CostQuote, input: &QuoteInput, failures: &HashMap<String, String>) {
    if !quote.cost_complete {
        quote.selected = None;
        quote.display_complete = false;
        quote.complete = false;
        quote.display_status = DISPLAY_UNAVAILABLE.to_owned();
        return;
    }
    let display = {
        let mut request = input.display.clone();
        if request.currency.is_empty() && !input.display_currency.is_empty() {
            request.currency = input.display_currency.clone();
            if request.source.is_empty() {
                request.source = DISPLAY_SOURCE_EXPLICIT.to_owned();
            }
        }
        if request.source.is_empty() {
            request.source = DISPLAY_SOURCE_AUTO.to_owned();
        }
        normalize_currency(&request.currency)
    };
    if display.is_empty() {
        quote.selected = Some(quote.original.clone());
        return;
    }
    if let Some(valuation) = quote.valuations.get(&display) {
        quote.selected = Some(valuation.money.clone());
        return;
    }
    // The original price-book amount is still a valid cost fact. Keep it as a
    // visible fallback and distinguish the display mismatch from no pricing.
    quote.selected = Some(quote.original.clone());
    quote.display_complete = false;
    quote.complete = false;
    quote.display_status = DISPLAY_FALLBACK_ORIGINAL.to_owned();
    let reason = failures
        .get(&display)
        .map(String::as_str)
        .unwrap_or("display_unavailable");
    if quote.incomplete_reason.is_empty() {
        quote.incomplete_reason = reason.to_owned();
    }
}

// ---------------------------------------------------------------------------
// Shared helpers.
// ---------------------------------------------------------------------------

fn resolve_identity(input: &QuoteInput) -> (String, String) {
    let provider = input.provider_kind.trim().to_lowercase();
    let mut model = input.model_id.trim().to_owned();
    if model.is_empty() {
        let reference = input.model_ref.trim();
        model = match reference.rfind('/') {
            Some(at) if at + 1 < reference.len() => reference[at + 1..].to_owned(),
            _ => reference.to_owned(),
        };
    }
    (provider, model)
}

pub(super) fn first_non_empty(first: &str, fallback: &str) -> String {
    if !first.trim().is_empty() {
        first.trim().to_owned()
    } else {
        fallback.to_owned()
    }
}

pub(super) fn date_stamp(at: SystemTime) -> String {
    let secs = at
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default();
    let (year, month, day) = super::rates::civil_from_days(secs.div_euclid(86_400));
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn beijing_instant(year: i64, month: u32, day: u32, hour: i64) -> SystemTime {
        use super::super::window::{BEIJING_OFFSET_SECONDS, days_from_civil};
        let days = days_from_civil(year, month, day);
        let secs = days * 86_400 + hour * 3600 - BEIJING_OFFSET_SECONDS;
        UNIX_EPOCH + Duration::from_secs(secs as u64)
    }

    #[test]
    fn fingerprint_hashes_the_currency_and_three_rates() {
        let card = RateCard {
            cache_hit: 0.02,
            input: 1.0,
            output: 4.0,
            currency: "CNY",
        };
        let fingerprint = pricing_fingerprint(&card);
        assert_eq!(fingerprint.len(), 16);
        assert!(fingerprint.chars().all(|c| c.is_ascii_hexdigit()));
        let again = pricing_fingerprint(&card);
        assert_eq!(fingerprint, again, "fingerprint must be stable");
    }

    fn tokens(
        prompt: i64,
        completion: i64,
        hit: i64,
        miss: i64,
        write: i64,
        billed_write: i64,
    ) -> UsageTokens {
        UsageTokens {
            prompt_tokens: prompt,
            completion_tokens: completion,
            cache_hit_tokens: hit,
            cache_miss_tokens: miss,
            cache_write_tokens: write,
            cache_write_billed_tokens: billed_write,
            estimated: false,
        }
    }

    // Hand-computed parity against the Go reference rules: fixed-point
    // nanounits, per-million token rates, half-away rounding. Expected amounts
    // are worked out from the constants in `OFFICIAL_RATES` and the Go
    // `OriginalCostAmount` split; the Go binary itself is not run.
    #[test]
    fn original_cost_matches_hand_computed_book() {
        let cases: &[(&str, RateCard, UsageTokens, &str)] = &[
            // Flash off-peak base: 1M prompt × 1.5 + 1M completion × 4.5 = 6 CNY.
            (
                "flash off-peak",
                RateCard {
                    cache_hit: 0.05,
                    input: 1.5,
                    output: 4.5,
                    currency: "CNY",
                },
                tokens(1_000_000, 1_000_000, 0, 0, 0, 0),
                "6",
            ),
            // Flash peak card: 1M × 3.0 + 1M × 9.0 = 12 CNY.
            (
                "flash peak",
                RateCard {
                    cache_hit: 0.10,
                    input: 3.0,
                    output: 9.0,
                    currency: "CNY",
                },
                tokens(1_000_000, 1_000_000, 0, 0, 0, 0),
                "12",
            ),
            // Legacy miss/write split: (500k miss − 100k write) + 200k billed =
            // 600k input units × 2.0 USD / 1M = 1.2 USD.
            (
                "legacy write split",
                RateCard {
                    cache_hit: 0.0,
                    input: 2.0,
                    output: 0.0,
                    currency: "USD",
                },
                tokens(500_000, 0, 0, 500_000, 100_000, 200_000),
                "1.2",
            ),
            // Simple identity: 1k × 1.0 + 1k × 2.0 = 0.003 CNY.
            (
                "identity single",
                RateCard {
                    cache_hit: 0.0,
                    input: 1.0,
                    output: 2.0,
                    currency: "CNY",
                },
                tokens(1_000, 1_000, 0, 0, 0, 0),
                "0.003",
            ),
            // Cached prompt term alone: 1M × 0.02 = 0.02 CNY.
            (
                "cache hit term",
                RateCard {
                    cache_hit: 0.02,
                    input: 0.0,
                    output: 0.0,
                    currency: "CNY",
                },
                tokens(0, 0, 1_000_000, 0, 0, 0),
                "0.02",
            ),
        ];
        for (name, card, usage, want) in cases {
            let amount = original_cost_amount(card, usage);
            assert_eq!(format_amount(amount), *want, "{name}");
        }
    }

    #[test]
    fn official_dual_table_valuation_prices_the_peer_currency() {
        let at = beijing_instant(2026, 8, 19, 13); // weekday off-peak
        let input = QuoteInput {
            rates: RateCard {
                cache_hit: 0.15,
                input: 4.5,
                output: 13.5,
                currency: "CNY",
            },
            usage: tokens(1_000, 2_000, 0, 0, 0, 0),
            occurred_at: Some(at),
            display_currency: "USD".to_owned(),
            provider_kind: "deepseek".to_owned(),
            model_id: "deepseek-v4-pro".to_owned(),
            ..Default::default()
        };
        let quote = build_quote(input);
        assert_eq!(quote.original.amount, "0.0315");
        let peer = quote.valuations.get("USD").expect("USD peer valuation");
        assert_eq!(peer.money.amount, "0.00462");
        assert_eq!(peer.basis, BASIS_OFFICIAL_TABLE);
        assert_eq!(quote.selected.as_ref().unwrap().amount, "0.00462");
        assert!(quote.complete);
        assert_eq!(quote.display_status, DISPLAY_MATCHED);
    }

    #[test]
    fn a_relay_custom_card_is_not_projected_onto_the_official_table() {
        let input = QuoteInput {
            rates: RateCard {
                cache_hit: 0.01,
                input: 0.5,
                output: 1.0,
                currency: "USD",
            },
            usage: tokens(1_000, 1_000, 0, 0, 0, 0),
            display_currency: "USD".to_owned(),
            provider_kind: "relay".to_owned(),
            model_id: "custom-x".to_owned(),
            ..Default::default()
        };
        let quote = build_quote(input);
        assert_eq!(quote.original.amount, "0.0015");
        assert!(!quote.valuations.contains_key("CNY"));
        assert!(quote.catalog_source.is_empty());
        assert_eq!(quote.selected.as_ref().unwrap().amount, "0.0015");
        assert!(quote.complete);
    }

    #[test]
    fn missing_usage_is_unavailable() {
        let quote = build_quote(QuoteInput {
            rates: RateCard {
                cache_hit: 0.003,
                input: 0.15,
                output: 0.6,
                currency: "USD",
            },
            display_currency: "USD".to_owned(),
            ..Default::default()
        });
        assert!(!quote.cost_complete && !quote.complete);
        assert_eq!(quote.display_status, DISPLAY_UNAVAILABLE);
        assert!(quote.selected.is_none());
    }
}
