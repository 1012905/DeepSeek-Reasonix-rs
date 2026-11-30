//! Cost views, billing modes and the vocabulary of an unpriced row.
//!
//! Every view partitions the same rows, so no row is counted twice within
//! one; a view a currency is not kept for reads the billed amounts.

use reasonix_contract::pricing::amount::{
    BILLING_MODE_SUBSCRIPTION_EQUIVALENT, normalize_currency, parse_amount,
};

use super::types::Entry;

/// The currencies a cost is tallied in: the empty view is each row's billed
/// currency, the others are the currencies vendors publish list prices in.
pub const COST_VIEWS: [&str; 3] = ["", "CNY", "USD"];

/// The cost mode of a subscription-equivalent quote: an API-priced estimate of
/// what a plan covered, not money billed.
pub const MODE_ESTIMATE: &str = "estimate";

/// The reason the quote path already records for a call with no price fact.
pub const REASON_NO_PRICE: &str = "no_price";

/// The view a display currency reads. A currency no view is kept for reads
/// the billed amounts, as does an empty preference.
pub fn cost_view(currency: &str) -> String {
    let currency = normalize_currency(currency);
    for view in COST_VIEWS {
        if view == currency {
            return view.to_string();
        }
    }
    String::new()
}

/// The cost mode a billing mode files its quotes under: the empty mode is
/// billed cost.
pub fn cost_mode(billing_mode: &str) -> String {
    if billing_mode == BILLING_MODE_SUBSCRIPTION_EQUIVALENT {
        return MODE_ESTIMATE.to_string();
    }
    String::new()
}

/// Whether a line that counted usage has no cost fact: a quote that said it
/// could not price the call, or no amount at all. Such a row's zero money is
/// unknown, not free. A turn marker counts no usage, so it is never an
/// unpriced call.
pub fn cost_incomplete(cost_complete: Option<bool>, total: i64, amount: &str) -> bool {
    if cost_complete == Some(false) {
        return true;
    }
    total > 0 && amount.trim().is_empty()
}

/// The reason behind an unpriced row, in the vocabulary the quote already
/// writes. A row that recorded no reason stays unpriced; only a row with no
/// cost fact takes the existing reason, and no reason is invented for the
/// others.
pub fn unpriced_reason(
    cost_complete: Option<bool>,
    total: i64,
    amount: &str,
    reason: &str,
) -> (String, bool) {
    if !cost_incomplete(cost_complete, total, amount) {
        return (String::new(), false);
    }
    let reason = reason.trim();
    if !reason.is_empty() {
        return (reason.to_string(), true);
    }
    if amount.trim().is_empty() {
        return (REASON_NO_PRICE.to_string(), true);
    }
    (String::new(), true)
}

/// The quote a stats line was written with, spelled as the line spells it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Priced {
    pub amount: String,
    pub currency: String,
    pub cny: String,
    pub usd: String,
    pub estimated: bool,
    /// The quote could not price the row's usage: its money is unknown, not
    /// zero.
    pub incomplete: bool,
    pub reason: String,
    pub billing_mode: String,
}

impl Entry {
    /// Attaches a line's quote. An amount that does not parse is dropped
    /// rather than guessed: a missing total beats a wrong one.
    pub fn with_cost(mut self, priced: Priced) -> Self {
        self.cost = 0;
        self.cost_currency = String::new();
        self.cost_estimated = priced.estimated;
        self.cost_incomplete = priced.incomplete;
        self.billing_mode = priced.billing_mode.clone();
        self.incomplete_reason = if priced.incomplete {
            priced.reason.clone()
        } else {
            String::new()
        };
        if let Some(amount) = parse_amount(&priced.amount) {
            self.cost = amount;
            self.cost_currency = normalize_currency(&priced.currency);
        }
        self.valuations.clear();
        for (currency, raw) in [("CNY", &priced.cny), ("USD", &priced.usd)] {
            if let Some(amount) = parse_amount(raw) {
                self.valuations.insert(currency.to_string(), amount);
            }
        }
        self
    }

    /// The row's cost as a view reads it: the vendor table's amount in the
    /// view's currency when one was quoted, otherwise what was billed.
    pub fn cost_in(&self, view: &str) -> (String, i64) {
        if !view.is_empty()
            && let Some(amount) = self.valuations.get(view)
        {
            return (view.to_string(), *amount);
        }
        (self.cost_currency.clone(), self.cost)
    }
}
