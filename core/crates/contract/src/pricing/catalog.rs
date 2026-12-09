//! The official vendor price book as catalog entries (Go
//! `internal/contract/pricing/catalog.go`). The built-in static table is the
//! only directory source this build ships: every row carries its per-vendor
//! `checked_on` stamp, and [`CATALOG_VERSION`] names the newest check across
//! vendors. A relay or custom price never matches an official row and quotes
//! its own card instead — the engine never projects a vendor's schedule onto
//! a number the user arranged.

use std::time::{SystemTime, UNIX_EPOCH};

use super::amount::normalize_currency;
use super::rates::RateCard;
use super::rates::{BILLING_MODE_PAYG, OFFICIAL_RATES, current_index_on, rate_model_for};
use super::window::DEEPSEEK_PEAK;

/// Stamp for the built-in table: the newest `checked_on` across every vendor
/// row (Google, 2026-10-17). Per-vendor dates ride each entry; this constant
/// names the book as a whole for ledger and diagnostics.
pub const CATALOG_VERSION: &str = "2026-10-17";

/// One official list price for a model in a billing currency, in the
/// generation in force today.
#[derive(Debug, Clone, Copy)]
pub struct CatalogEntry {
    pub provider: &'static str,
    pub model: &'static str,
    pub currency: &'static str,
    pub billing_mode: &'static str,
    pub doc_url: &'static str,
    pub notes: &'static str,
    pub checked_on: &'static str,
    /// Off-peak (or round-the-clock) card.
    pub base: RateCard,
    /// Peak card inside the window; `None` when the vendor bills one rate.
    pub peak: Option<RateCard>,
    /// The vendor's schedule; `None` when there is no peak band.
    pub window: Option<&'static super::window::PeakWindow>,
}

/// The built-in price book, current generation of every row plus the retired
/// DeepSeek names that bill at the flash rate under their own id.
pub fn official_catalog() -> Vec<CatalogEntry> {
    let day = today_utc();
    catalog_on(&day)
}

/// The catalog as read against a specific UTC day (`YYYY-MM-DD`), so tests pin
/// a dated generation without depending on the wall clock.
pub fn catalog_on(day: &str) -> Vec<CatalogEntry> {
    let mut entries = Vec::with_capacity(OFFICIAL_RATES.len());
    for row in OFFICIAL_RATES {
        if row.rates.is_empty() {
            continue;
        }
        let generation = &row.rates[current_index_on(row, day)];
        let base = CatalogEntry {
            provider: row.provider,
            model: row.model,
            currency: row.currency,
            billing_mode: row.billing_mode,
            doc_url: row.doc_url,
            notes: row.notes,
            checked_on: row.checked_on,
            base: generation.base,
            peak: generation.peak,
            window: if row.provider == "deepseek" {
                Some(&DEEPSEEK_PEAK)
            } else {
                None
            },
        };
        entries.push(base);
        // Retired flash names bill at the flash rate under their own id, the
        // same append the Go `officialCatalogRows` makes.
        if row.provider == "deepseek" && row.model == "deepseek-flash" {
            for retired in super::rates::retired_deepseek_flash_models() {
                entries.push(CatalogEntry {
                    model: retired,
                    ..base
                });
            }
        }
    }
    entries
}

/// Finds an official entry by provider, model, currency and billing mode
/// (Go `LookupCatalog`). An empty billing mode matches pay-as-you-go first;
/// a payg row is the fallback otherwise.
pub fn lookup_catalog(
    provider: &str,
    model: &str,
    currency: &str,
    billing_mode: &str,
) -> Option<CatalogEntry> {
    let provider = provider.trim().to_lowercase();
    let model = rate_model_for(&provider, model.trim());
    let currency = normalize_currency(currency);
    let billing_mode = billing_mode.trim();
    let billing_mode = if billing_mode.is_empty() {
        BILLING_MODE_PAYG
    } else {
        billing_mode
    };
    let mut fallback: Option<CatalogEntry> = None;
    for entry in official_catalog() {
        if entry.provider != provider || entry.model != model {
            continue;
        }
        if normalize_currency(entry.currency) != currency {
            continue;
        }
        if entry.billing_mode == billing_mode {
            return Some(entry);
        }
        if entry.billing_mode == BILLING_MODE_PAYG {
            fallback = Some(entry);
        }
    }
    fallback
}

/// Whether `rates` equals a known official entry for the model (Go
/// `MatchesCatalog`). Either the base or the peak card identifies the
/// vendor's own price; which one a user configured says nothing about the
/// hour they are billing in.
pub fn matches_catalog(provider: &str, model: &str, rates: &RateCard) -> Option<CatalogEntry> {
    let currency = normalize_currency(rates.currency);
    let provider = provider.trim().to_lowercase();
    let model = rate_model_for(&provider, model.trim());
    for entry in official_catalog() {
        if entry.provider != provider || entry.model != model {
            continue;
        }
        if normalize_currency(entry.currency) != currency {
            continue;
        }
        if same_card(&entry.base, rates) || entry.peak.is_some_and(|peak| same_card(&peak, rates)) {
            return Some(entry);
        }
    }
    None
}

impl CatalogEntry {
    /// What this entry charges at `t`: the peak card inside its window, the
    /// base card everywhere else. An entry without a window charges one rate,
    /// and then `t` does not matter (Go `CatalogEntry.RatesAt`).
    pub fn rates_at(&self, t: SystemTime) -> RateCard {
        let peak = self.peak;
        if let Some(window) = self.window
            && window.is_peak(t)
            && let Some(mut peak) = peak
        {
            peak.currency = self.currency;
            return peak;
        }
        let mut base = self.base;
        base.currency = self.currency;
        base
    }
}

fn same_card(a: &RateCard, b: &RateCard) -> bool {
    a.cache_hit == b.cache_hit && a.input == b.input && a.output == b.output
}

/// Today in UTC as `YYYY-MM-DD`, the day a dated generation is read against.
fn today_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default();
    let (year, month, day) = super::rates::civil_from_days(secs.div_euclid(86_400));
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_rows_carry_a_version_stamp_and_per_vendor_dates() {
        assert!(!CATALOG_VERSION.is_empty());
        let book = official_catalog();
        assert!(book.iter().any(|e| e.checked_on == "2026-10-17"));
    }

    #[test]
    fn lookup_finds_the_payg_row_and_falls_back_to_it() {
        let entry = lookup_catalog("deepseek", "deepseek-v4-pro", "CNY", "").expect("row");
        assert_eq!(entry.provider, "deepseek");
        assert_eq!(entry.billing_mode, BILLING_MODE_PAYG);
        assert!(lookup_catalog("relay", "nope", "CNY", "").is_none());
    }

    #[test]
    fn an_official_card_matches_either_base_or_peak() {
        let official = RateCard {
            cache_hit: 0.15,
            input: 4.5,
            output: 13.5,
            currency: "CNY",
        };
        assert!(matches_catalog("deepseek", "deepseek-v4-pro", &official).is_some());
        let chosen = RateCard {
            cache_hit: 0.01,
            input: 0.5,
            output: 1.0,
            currency: "CNY",
        };
        assert!(matches_catalog("deepseek", "deepseek-v4-pro", &chosen).is_none());
    }

    #[test]
    fn retired_flash_names_bill_at_the_flash_rate() {
        let entry = lookup_catalog("deepseek", "deepseek-v4-flash", "USD", "");
        assert!(entry.is_some());
    }

    #[test]
    fn rate_model_resolution_keeps_working() {
        assert_eq!(
            rate_model_for("deepseek", "deepseek-v4-flash"),
            "deepseek-flash"
        );
    }
}
