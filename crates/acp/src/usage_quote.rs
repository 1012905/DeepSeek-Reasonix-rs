//! Cost accumulation for the status usage block and the persisted usage
//! round-trip (status.go:159-241, 380-470).
//!
//! The reference sums priced events into a decimal money amount and keeps the
//! currency consistent: a priced event whose currency differs from the running
//! one invalidates the total, and an incomplete quote marks the cost
//! incomplete. Money arrives as a decimal string, so the sum is computed on
//! the decimal text rather than on a float.

use serde::{Deserialize, Serialize};

use crate::status::ReasonixUsage;
use crate::usage::{DEFAULT_USAGE_SOURCE, UsageTotals, resolve_source};

/// One priced usage event, as the ACP layer sees it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuotedUsage {
    pub tokens: UsageTotals,
    /// Decimal money amount of the event, empty when the event was unpriced.
    pub amount: String,
    /// Currency of `amount`, empty when the event was unpriced.
    pub currency: String,
    /// Whether the quote covered the whole event.
    pub complete: bool,
}

impl QuotedUsage {
    /// An unpriced usage event.
    pub fn unpriced(tokens: UsageTotals) -> Self {
        Self {
            tokens,
            amount: String::new(),
            currency: String::new(),
            complete: false,
        }
    }

    /// A priced usage event.
    pub fn priced(tokens: UsageTotals, amount: &str, currency: &str, complete: bool) -> Self {
        Self {
            tokens,
            amount: amount.to_owned(),
            currency: currency.to_owned(),
            complete,
        }
    }
}

/// Token, cost, and provenance accumulator behind one usage block.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CostAccumulator {
    pub tokens: UsageTotals,
    /// Number of usage events seen.
    pub events: i64,
    /// Number of events that carried a price.
    pub priced_events: i64,
    /// Running money total, decimal text.
    pub amount: String,
    /// Currency of the running total; empty once it became inconsistent.
    pub currency: String,
    /// Whether the running total covers every priced event.
    pub complete: bool,
}

impl CostAccumulator {
    /// A fresh accumulator with the default usage source.
    pub fn new() -> Self {
        Self {
            tokens: UsageTotals::empty(),
            currency: String::new(),
            ..Default::default()
        }
    }

    /// Adds one usage event, priced or not (status.go:171-241).
    ///
    /// The source resolution and the `estimated` OR match the token
    /// accumulator; the money total only moves for a priced event whose
    /// currency matches the running one.
    pub fn add(&mut self, usage: &QuotedUsage) {
        self.tokens.add(&usage.tokens);
        self.events += 1;

        let source = if usage.tokens.usage_source.trim().is_empty() {
            DEFAULT_USAGE_SOURCE.to_owned()
        } else {
            usage.tokens.usage_source.trim().to_owned()
        };
        self.tokens.usage_source = resolve_source(&self.tokens.usage_source, &source);

        if usage.amount.trim().is_empty() || usage.currency.trim().is_empty() {
            return;
        }
        self.priced_events += 1;
        self.tokens.estimated = true;
        let currency = usage.currency.trim().to_owned();
        if self.priced_events == 1 {
            self.currency = currency;
            self.complete = usage.complete;
        } else if self.currency != currency {
            self.currency = currency;
        }
        if !usage.complete {
            self.complete = false;
        }
        self.amount = add_decimal(&self.amount, usage.amount.trim());
    }

    /// The wire block for this accumulator. A cost rides only when every usage
    /// event carried a price and the currency stayed consistent.
    pub fn wire(&self) -> ReasonixUsage {
        let mut usage = ReasonixUsage {
            prompt_tokens: self.tokens.prompt_tokens,
            completion_tokens: self.tokens.completion_tokens,
            reasoning_tokens: self.tokens.reasoning_tokens,
            cache_hit_tokens: self.tokens.cache_hit_tokens,
            cache_miss_tokens: self.tokens.cache_miss_tokens,
            estimated: Some(self.tokens.estimated),
            usage_source: if self.tokens.usage_source.trim().is_empty() {
                DEFAULT_USAGE_SOURCE.to_owned()
            } else {
                self.tokens.usage_source.clone()
            },
            ..Default::default()
        };
        let total = self.tokens.cache_hit_tokens + self.tokens.cache_miss_tokens;
        if total > 0 {
            usage.cache_hit_ratio = Some(self.tokens.cache_hit_tokens as f64 / total as f64);
        }
        if self.events > 0
            && self.priced_events == self.events
            && !self.currency.is_empty()
            && let Some(amount) = decimal_to_f64(&self.amount)
        {
            usage.estimated_cost = Some(amount);
            usage.currency = Some(self.currency.clone());
            usage.cost_complete = Some(self.complete);
        }
        usage
    }
}

/// The persisted form of one usage accumulator (status.go:425-441).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PersistedUsage {
    #[serde(rename = "promptTokens")]
    pub prompt_tokens: i64,
    #[serde(rename = "completionTokens")]
    pub completion_tokens: i64,
    #[serde(rename = "reasoningTokens")]
    pub reasoning_tokens: i64,
    #[serde(rename = "cacheHitTokens")]
    pub cache_hit_tokens: i64,
    #[serde(rename = "cacheMissTokens")]
    pub cache_miss_tokens: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub estimated: bool,
    pub events: i64,
    #[serde(rename = "pricedEvents")]
    pub priced_events: i64,
    #[serde(rename = "estimatedCost")]
    pub estimated_cost: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub currency: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(
        rename = "costComplete",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub cost_complete: Option<bool>,
}

/// Persists one accumulator. `costComplete` rides only when the accumulator
/// saw a priced event (status.go:443-457).
pub fn persist_usage(accumulator: &CostAccumulator) -> PersistedUsage {
    PersistedUsage {
        prompt_tokens: accumulator.tokens.prompt_tokens,
        completion_tokens: accumulator.tokens.completion_tokens,
        reasoning_tokens: accumulator.tokens.reasoning_tokens,
        cache_hit_tokens: accumulator.tokens.cache_hit_tokens,
        cache_miss_tokens: accumulator.tokens.cache_miss_tokens,
        estimated: accumulator.tokens.estimated,
        events: accumulator.events,
        priced_events: accumulator.priced_events,
        estimated_cost: accumulator.amount.clone(),
        currency: accumulator.currency.clone(),
        source: accumulator.tokens.usage_source.clone(),
        cost_complete: if accumulator.priced_events > 0 {
            Some(accumulator.complete)
        } else {
            None
        },
    }
}

/// Restores one accumulator from its persisted form (status.go:459-472).
pub fn restore_usage(saved: &PersistedUsage) -> CostAccumulator {
    let complete = if saved.priced_events > 0 && !saved.currency.is_empty() {
        saved.cost_complete.unwrap_or(true)
    } else {
        false
    };
    CostAccumulator {
        tokens: UsageTotals {
            prompt_tokens: saved.prompt_tokens,
            completion_tokens: saved.completion_tokens,
            reasoning_tokens: saved.reasoning_tokens,
            cache_hit_tokens: saved.cache_hit_tokens,
            cache_miss_tokens: saved.cache_miss_tokens,
            estimated: saved.estimated,
            usage_source: if saved.source.trim().is_empty() {
                DEFAULT_USAGE_SOURCE.to_owned()
            } else {
                saved.source.clone()
            },
        },
        events: saved.events,
        priced_events: saved.priced_events,
        amount: saved.estimated_cost.clone(),
        currency: saved.currency.clone(),
        complete,
    }
}

/// Adds two decimal money strings, keeping the wider scale (status.go:171-241
/// sums `Money` amounts exactly).
pub fn add_decimal(a: &str, b: &str) -> String {
    let (a_sign, a_int, a_frac) = split_decimal(a);
    let (b_sign, b_int, b_frac) = split_decimal(b);
    let scale = a_frac.len().max(b_frac.len());
    let a_value = scaled(&a_int, &a_frac, scale);
    let b_value = scaled(&b_int, &b_frac, scale);
    let sum = match (a_sign, b_sign) {
        (false, false) => a_value + b_value,
        (true, true) => -(a_value + b_value),
        (true, false) => b_value - a_value,
        (false, true) => a_value - b_value,
    };
    let negative = sum < 0;
    let magnitude = sum.unsigned_abs();
    format_decimal(magnitude, scale, negative)
}

/// Parses a decimal string into its sign, integer part, and fraction digits.
fn split_decimal(value: &str) -> (bool, String, String) {
    let trimmed = value.trim();
    let (negative, rest) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed),
    };
    let rest = rest.strip_prefix('+').unwrap_or(rest);
    match rest.split_once('.') {
        Some((int_part, frac_part)) => (
            negative,
            int_part.trim_start_matches('0').to_owned(),
            frac_part.trim_end_matches('0').to_owned(),
        ),
        None => (
            negative,
            rest.trim_start_matches('0').to_owned(),
            String::new(),
        ),
    }
}

/// Scales an integer/fraction pair to a common scale and returns its value.
fn scaled(int_part: &str, frac_part: &str, scale: usize) -> i128 {
    let int_value: i128 = if int_part.is_empty() {
        0
    } else {
        int_part.parse().unwrap_or(0)
    };
    let mut digits = frac_part.to_owned();
    while digits.len() < scale {
        digits.push('0');
    }
    let frac_value: i128 = if digits.is_empty() {
        0
    } else {
        digits.parse().unwrap_or(0)
    };
    int_value * 10i128.pow(scale as u32) + frac_value
}

/// Renders a scaled magnitude back into decimal text.
fn format_decimal(magnitude: u128, scale: usize, negative: bool) -> String {
    if scale == 0 {
        let text = magnitude.to_string();
        return if negative && magnitude != 0 {
            format!("-{text}")
        } else {
            text
        };
    }
    let divisor = 10u128.pow(scale as u32);
    let int_part = magnitude / divisor;
    let frac_part = magnitude % divisor;
    let mut frac = format!("{frac_part:0width$}", width = scale);
    while frac.ends_with('0') {
        frac.pop();
    }
    if frac.is_empty() {
        let text = int_part.to_string();
        return if negative && magnitude != 0 {
            format!("-{text}")
        } else {
            text
        };
    }
    let text = format!("{int_part}.{frac}");
    if negative && magnitude != 0 {
        format!("-{text}")
    } else {
        text
    }
}

/// Converts a decimal money string into a float for the wire block.
fn decimal_to_f64(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(prompt: i64, completion: i64) -> UsageTotals {
        UsageTotals {
            prompt_tokens: prompt,
            completion_tokens: completion,
            usage_source: DEFAULT_USAGE_SOURCE.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn priced_events_sum_and_report_the_cost() {
        let mut acc = CostAccumulator::new();
        acc.add(&QuotedUsage::priced(tokens(10, 5), "0.25", "USD", true));
        acc.add(&QuotedUsage::priced(tokens(2, 1), "0.10", "USD", true));
        let wire = acc.wire();
        assert_eq!(wire.prompt_tokens, 12);
        assert_eq!(wire.estimated_cost, Some(0.35));
        assert_eq!(wire.currency.as_deref(), Some("USD"));
        assert_eq!(wire.cost_complete, Some(true));
        assert_eq!(wire.cache_hit_ratio, None);
    }

    #[test]
    fn an_unpriced_event_withholds_the_cost() {
        let mut acc = CostAccumulator::new();
        acc.add(&QuotedUsage::priced(tokens(10, 5), "0.25", "USD", true));
        acc.add(&QuotedUsage::unpriced(tokens(1, 1)));
        let wire = acc.wire();
        assert_eq!(wire.estimated_cost, None);
        assert_eq!(wire.currency, None);
        assert_eq!(wire.cost_complete, None);
    }

    #[test]
    fn an_incomplete_quote_marks_the_cost_incomplete() {
        let mut acc = CostAccumulator::new();
        acc.add(&QuotedUsage::priced(tokens(1, 1), "0.25", "USD", false));
        let wire = acc.wire();
        assert_eq!(wire.cost_complete, Some(false));
        assert_eq!(wire.estimated_cost, Some(0.25));
    }

    #[test]
    fn a_currency_change_keeps_the_latest_currency() {
        let mut acc = CostAccumulator::new();
        acc.add(&QuotedUsage::priced(tokens(1, 1), "0.25", "USD", true));
        acc.add(&QuotedUsage::priced(tokens(1, 1), "0.30", "CNY", true));
        let wire = acc.wire();
        assert_eq!(wire.currency.as_deref(), Some("CNY"));
        assert_eq!(wire.estimated_cost, Some(0.55));
    }

    #[test]
    fn decimal_addition_keeps_scale_and_trims_zeros() {
        assert_eq!(add_decimal("0.1", "0.2"), "0.3");
        assert_eq!(add_decimal("1.005", "2.5"), "3.505");
        assert_eq!(add_decimal("", "2"), "2");
        assert_eq!(add_decimal("0.10", "0.05"), "0.15");
    }

    #[test]
    fn persisted_usage_round_trips() {
        let mut acc = CostAccumulator::new();
        acc.add(&QuotedUsage::priced(tokens(10, 5), "0.25", "USD", true));
        let saved = persist_usage(&acc);
        assert_eq!(saved.events, 1);
        assert_eq!(saved.priced_events, 1);
        assert_eq!(saved.cost_complete, Some(true));

        let restored = restore_usage(&saved);
        assert_eq!(restored.tokens.prompt_tokens, 10);
        assert_eq!(restored.currency, "USD");
        assert_eq!(restored.amount, "0.25");
        assert!(restored.complete);
    }

    #[test]
    fn an_unpriced_accumulator_persists_without_a_cost_completeness_flag() {
        let mut acc = CostAccumulator::new();
        acc.add(&QuotedUsage::unpriced(tokens(1, 1)));
        let saved = persist_usage(&acc);
        assert_eq!(saved.cost_complete, None);
        assert_eq!(saved.priced_events, 0);
    }

    #[test]
    fn mixed_sources_report_mixed() {
        let mut acc = CostAccumulator::new();
        let mut planner = tokens(1, 1);
        planner.usage_source = "planner".to_owned();
        acc.add(&QuotedUsage::unpriced(planner));
        acc.add(&QuotedUsage::unpriced(tokens(1, 1)));
        assert_eq!(acc.tokens.usage_source, "mixed");
    }
}
