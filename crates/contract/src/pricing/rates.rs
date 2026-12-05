//! Every rate this project has shipped for a vendor's model, and the two
//! questions that asks: what it costs now, and what it used to cost.
//!
//! A price change appends a generation rather than editing one: that is what
//! leaves the superseded rate where a stored price can still be recognised as
//! this project's own default instead of a number its user chose.

use std::time::{SystemTime, UNIX_EPOCH};

pub use super::amount::BILLING_MODE_SUBSCRIPTION_EQUIVALENT;

/// The billing mode of a metered connection.
pub const BILLING_MODE_PAYG: &str = "payg";

/// One published pair. `peak` is none for a generation the vendor billed at a
/// single rate around the clock.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RateCard {
    /// Per 1M cached prompt tokens.
    pub cache_hit: f64,
    /// Per 1M uncached prompt tokens.
    pub input: f64,
    /// Per 1M completion tokens.
    pub output: f64,
    /// ISO billing currency for this card.
    pub currency: &'static str,
}

/// One generation of a vendor's price, oldest first.
#[derive(Debug, Clone, Copy)]
pub struct RateGeneration {
    pub base: RateCard,
    pub peak: Option<RateCard>,
    /// The first day (YYYY-MM-DD, UTC) this generation is billed; empty means
    /// from when it shipped. An announced change is appended with its date.
    pub from: &'static str,
}

/// One vendor's model, in one currency, under one billing mode, with every rate
/// this project has shipped for it.
#[derive(Debug, Clone, Copy)]
pub struct OfficialRateRow {
    pub provider: &'static str,
    pub model: &'static str,
    pub currency: &'static str,
    pub billing_mode: &'static str,
    pub doc_url: &'static str,
    pub notes: &'static str,
    /// When a person last read `doc_url` and confirmed these numbers. No vendor
    /// here serves prices over an API, so this date is all that stands between a
    /// price change and a readout that is quietly wrong.
    pub checked_on: &'static str,
    /// Oldest first; the last entry in force is what this costs today.
    pub rates: &'static [RateGeneration],
}

/// CatalogSourceURLs document public pricing pages.
pub const DOC_DEEPSEEK_PRICING: &str = "https://api-docs.deepseek.com/quick_start/pricing";
pub const DOC_DEEPSEEK_PRICING_CNY: &str =
    "https://api-docs.deepseek.com/zh-cn/quick_start/pricing";
pub const DOC_LONGCAT_PRICING_USD: &str =
    "https://longcat.chat/platform/docs/Pricing/LongCat-2.0.html";
pub const DOC_LONGCAT_PRICING_CNY: &str =
    "https://longcat.chat/platform/docs/zh/pricing/long-cat-2.0";
pub const DOC_MIMO_PAYG: &str = "https://mimo.mi.com/docs/price/pay-as-you-go";
pub const DOC_MIMO_TOKEN_PLAN: &str = "https://platform.xiaomimimo.com/token-plan";
pub const DOC_GEMINI_PRICING: &str = "https://ai.google.dev/gemini-api/docs/pricing";

/// When the tables below were last read off the vendors' pages. DeepSeek, MiMo
/// and Google carry their own date, because confirming one vendor's prices says
/// nothing about another's.
const CHECKED_ON: &str = "2026-08-22";
const DEEPSEEK_CHECKED_ON: &str = "2026-09-13";
const MIMO_CHECKED_ON: &str = "2026-10-06";
const GOOGLE_CHECKED_ON: &str = "2026-10-17";

/// The price book.
pub const OFFICIAL_RATES: &[OfficialRateRow] = &[
    OfficialRateRow {
        provider: "deepseek",
        model: "deepseek-flash",
        currency: "CNY",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_DEEPSEEK_PRICING,
        notes: "",
        checked_on: DEEPSEEK_CHECKED_ON,
        rates: &[
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.02,
                    input: 1.0,
                    output: 2.0,
                    currency: "CNY",
                },
                peak: None,
                from: "",
            },
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.05,
                    input: 1.5,
                    output: 4.5,
                    currency: "CNY",
                },
                peak: Some(RateCard {
                    cache_hit: 0.10,
                    input: 3.0,
                    output: 9.0,
                    currency: "CNY",
                }),
                from: "",
            },
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.02,
                    input: 1.0,
                    output: 4.0,
                    currency: "CNY",
                },
                peak: Some(RateCard {
                    cache_hit: 0.04,
                    input: 2.0,
                    output: 8.0,
                    currency: "CNY",
                }),
                from: "",
            },
        ],
    },
    OfficialRateRow {
        provider: "deepseek",
        model: "deepseek-flash",
        currency: "USD",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_DEEPSEEK_PRICING,
        notes: "",
        checked_on: DEEPSEEK_CHECKED_ON,
        rates: &[
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.0028,
                    input: 0.14,
                    output: 0.28,
                    currency: "USD",
                },
                peak: None,
                from: "",
            },
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.007,
                    input: 0.22,
                    output: 0.66,
                    currency: "USD",
                },
                peak: Some(RateCard {
                    cache_hit: 0.014,
                    input: 0.44,
                    output: 1.32,
                    currency: "USD",
                }),
                from: "",
            },
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.003,
                    input: 0.15,
                    output: 0.6,
                    currency: "USD",
                },
                peak: Some(RateCard {
                    cache_hit: 0.006,
                    input: 0.3,
                    output: 1.2,
                    currency: "USD",
                }),
                from: "",
            },
        ],
    },
    OfficialRateRow {
        provider: "deepseek",
        model: "deepseek-v4-pro",
        currency: "CNY",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_DEEPSEEK_PRICING,
        notes: "",
        checked_on: DEEPSEEK_CHECKED_ON,
        rates: &[
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.025,
                    input: 3.0,
                    output: 6.0,
                    currency: "CNY",
                },
                peak: None,
                from: "",
            },
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.15,
                    input: 4.5,
                    output: 13.5,
                    currency: "CNY",
                },
                peak: Some(RateCard {
                    cache_hit: 0.30,
                    input: 9.0,
                    output: 27.0,
                    currency: "CNY",
                }),
                from: "",
            },
        ],
    },
    OfficialRateRow {
        provider: "deepseek",
        model: "deepseek-v4-pro",
        currency: "USD",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_DEEPSEEK_PRICING,
        notes: "",
        checked_on: DEEPSEEK_CHECKED_ON,
        rates: &[
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.003625,
                    input: 0.435,
                    output: 0.87,
                    currency: "USD",
                },
                peak: None,
                from: "",
            },
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.022,
                    input: 0.66,
                    output: 1.98,
                    currency: "USD",
                },
                peak: Some(RateCard {
                    cache_hit: 0.044,
                    input: 1.32,
                    output: 3.96,
                    currency: "USD",
                }),
                from: "",
            },
        ],
    },
    // LongCat's launch discount, for which the vendor publishes no end date. List
    // price is CNY 0.10/5/20, USD 0.015/0.75/2.95 — what these revert to, and why
    // CheckedOn earns its place here.
    OfficialRateRow {
        provider: "longcat",
        model: "LongCat-2.0",
        currency: "CNY",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_LONGCAT_PRICING_CNY,
        notes: "launch_discount_no_end_date",
        checked_on: CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.04,
                input: 2.0,
                output: 8.0,
                currency: "CNY",
            },
            peak: None,
            from: "",
        }],
    },
    OfficialRateRow {
        provider: "longcat",
        model: "LongCat-2.0",
        currency: "USD",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_LONGCAT_PRICING_USD,
        notes: "launch_discount_no_end_date",
        checked_on: CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.006,
                input: 0.30,
                output: 1.20,
                currency: "USD",
            },
            peak: None,
            from: "",
        }],
    },
    // Google: the two flash models double on 2027-01-01, hence the dated
    // generation. gemini-3.1-pro-preview is the rate up to 200k prompt tokens.
    OfficialRateRow {
        provider: "google",
        model: "gemini-3.8-flash",
        currency: "USD",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_GEMINI_PRICING,
        notes: "",
        checked_on: GOOGLE_CHECKED_ON,
        rates: &[
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.075,
                    input: 0.75,
                    output: 3.75,
                    currency: "USD",
                },
                peak: None,
                from: "",
            },
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.15,
                    input: 1.50,
                    output: 7.50,
                    currency: "USD",
                },
                peak: None,
                from: "2027-01-01",
            },
        ],
    },
    OfficialRateRow {
        provider: "google",
        model: "gemini-3.6-flash",
        currency: "USD",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_GEMINI_PRICING,
        notes: "",
        checked_on: GOOGLE_CHECKED_ON,
        rates: &[
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.075,
                    input: 0.75,
                    output: 3.75,
                    currency: "USD",
                },
                peak: None,
                from: "",
            },
            RateGeneration {
                base: RateCard {
                    cache_hit: 0.15,
                    input: 1.50,
                    output: 7.50,
                    currency: "USD",
                },
                peak: None,
                from: "2027-01-01",
            },
        ],
    },
    OfficialRateRow {
        provider: "google",
        model: "gemini-3.5-flash-lite",
        currency: "USD",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_GEMINI_PRICING,
        notes: "",
        checked_on: GOOGLE_CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.03,
                input: 0.30,
                output: 2.50,
                currency: "USD",
            },
            peak: None,
            from: "",
        }],
    },
    OfficialRateRow {
        provider: "google",
        model: "gemini-3.1-pro-preview",
        currency: "USD",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_GEMINI_PRICING,
        notes: "up_to_200k_prompt_tokens",
        checked_on: GOOGLE_CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.20,
                input: 2.00,
                output: 12.00,
                currency: "USD",
            },
            peak: None,
            from: "",
        }],
    },
    // MiMo domestic PAYG; the Token Plan bills the same rates as
    // subscription_equivalent.
    OfficialRateRow {
        provider: "mimo",
        model: "mimo-v2.5-pro",
        currency: "CNY",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_MIMO_PAYG,
        notes: "",
        checked_on: CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.025,
                input: 3.0,
                output: 6.0,
                currency: "CNY",
            },
            peak: None,
            from: "",
        }],
    },
    OfficialRateRow {
        provider: "mimo",
        model: "mimo-v2.5",
        currency: "CNY",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_MIMO_PAYG,
        notes: "",
        checked_on: CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.02,
                input: 1.0,
                output: 2.0,
                currency: "CNY",
            },
            peak: None,
            from: "",
        }],
    },
    // Not on the vendor's price page as of checked_on. Kept because removing a
    // rate is what turns a still-configured model's cost silently into zero.
    OfficialRateRow {
        provider: "mimo",
        model: "mimo-v2-flash",
        currency: "CNY",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_MIMO_PAYG,
        notes: "not_on_vendor_page",
        checked_on: CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.07,
                input: 0.70,
                output: 2.10,
                currency: "CNY",
            },
            peak: None,
            from: "",
        }],
    },
    OfficialRateRow {
        provider: "mimo",
        model: "mimo-v2.5-pro",
        currency: "CNY",
        billing_mode: BILLING_MODE_SUBSCRIPTION_EQUIVALENT,
        doc_url: DOC_MIMO_TOKEN_PLAN,
        notes: "payg_equivalent_not_plan_bill",
        checked_on: CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.025,
                input: 3.0,
                output: 6.0,
                currency: "CNY",
            },
            peak: None,
            from: "",
        }],
    },
    OfficialRateRow {
        provider: "mimo",
        model: "mimo-v2.5",
        currency: "CNY",
        billing_mode: BILLING_MODE_SUBSCRIPTION_EQUIVALENT,
        doc_url: DOC_MIMO_TOKEN_PLAN,
        notes: "payg_equivalent_not_plan_bill",
        checked_on: CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.02,
                input: 1.0,
                output: 2.0,
                currency: "CNY",
            },
            peak: None,
            from: "",
        }],
    },
    OfficialRateRow {
        provider: "mimo",
        model: "mimo-v2.6-pro",
        currency: "CNY",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_MIMO_PAYG,
        notes: "",
        checked_on: MIMO_CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.025,
                input: 3.0,
                output: 6.0,
                currency: "CNY",
            },
            peak: None,
            from: "",
        }],
    },
    OfficialRateRow {
        provider: "mimo",
        model: "mimo-v2.6-flash",
        currency: "CNY",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_MIMO_PAYG,
        notes: "",
        checked_on: MIMO_CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.02,
                input: 1.0,
                output: 2.0,
                currency: "CNY",
            },
            peak: None,
            from: "",
        }],
    },
    OfficialRateRow {
        provider: "mimo",
        model: "mimo-v2.6-pro-ultraspeed",
        currency: "CNY",
        billing_mode: BILLING_MODE_PAYG,
        doc_url: DOC_MIMO_PAYG,
        notes: "",
        checked_on: MIMO_CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.25,
                input: 30.0,
                output: 60.0,
                currency: "CNY",
            },
            peak: None,
            from: "",
        }],
    },
    OfficialRateRow {
        provider: "mimo",
        model: "mimo-v2.6-pro",
        currency: "CNY",
        billing_mode: BILLING_MODE_SUBSCRIPTION_EQUIVALENT,
        doc_url: DOC_MIMO_TOKEN_PLAN,
        notes: "payg_equivalent_not_plan_bill",
        checked_on: MIMO_CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.025,
                input: 3.0,
                output: 6.0,
                currency: "CNY",
            },
            peak: None,
            from: "",
        }],
    },
    OfficialRateRow {
        provider: "mimo",
        model: "mimo-v2.6-flash",
        currency: "CNY",
        billing_mode: BILLING_MODE_SUBSCRIPTION_EQUIVALENT,
        doc_url: DOC_MIMO_TOKEN_PLAN,
        notes: "payg_equivalent_not_plan_bill",
        checked_on: MIMO_CHECKED_ON,
        rates: &[RateGeneration {
            base: RateCard {
                cache_hit: 0.02,
                input: 1.0,
                output: 2.0,
                currency: "CNY",
            },
            peak: None,
            from: "",
        }],
    },
];

/// Names DeepSeek still answers as its current flash model, at that model's
/// price. Owned here because that is where the rates they bill at live.
const RETIRED_DEEPSEEK_FLASH_MODELS: [&str; 2] =
    ["deepseek-v4-flash", "deepseek-v4-flash-vision-exp"];

pub fn retired_deepseek_flash_models() -> &'static [&'static str] {
    &RETIRED_DEEPSEEK_FLASH_MODELS
}

/// Which model's rate a name is billed at — a retired name at the model that
/// replaced it, an older spelling at the one it was renamed from. Scoped to
/// billing on purpose: two models can share a rate without being the same model.
pub fn rate_model_for(provider: &str, model: &str) -> String {
    let model = model.trim();
    match provider.trim().to_lowercase().as_str() {
        "deepseek" if RETIRED_DEEPSEEK_FLASH_MODELS.contains(&model) => "deepseek-flash".to_owned(),
        "mimo" => match model {
            "mimo-v2-pro" => "mimo-v2.5-pro".to_owned(),
            "mimo-v2-omni" => "mimo-v2.5".to_owned(),
            other => other.to_owned(),
        },
        _ => model.to_owned(),
    }
}

/// What a vendor's rates are quoted in when an entry does not say. A vendor
/// publishing one currency leaves no choice; DeepSeek prices in both, and USD is
/// what an entry that never chose has been read as.
pub fn default_currency(provider: &str) -> String {
    let provider = provider.trim().to_lowercase();
    let mut seen: Vec<&str> = Vec::new();
    for row in OFFICIAL_RATES {
        if row.provider == provider && !seen.contains(&row.currency) {
            seen.push(row.currency);
        }
    }
    match seen.as_slice() {
        [only] => (*only).to_owned(),
        _ => "USD".to_owned(),
    }
}

/// The catalog provider whose official prices are served at a lowercase API
/// host, or "" when the address is not a vendor's own. Host equality is the
/// test: a reseller bills on its own terms even when it serves the same model.
pub fn official_provider_for_host(host: &str) -> &'static str {
    match host.trim().to_lowercase().as_str() {
        "api.deepseek.com" => "deepseek",
        "api.longcat.chat" => "longcat",
        "generativelanguage.googleapis.com" => "google",
        "api.xiaomimimo.com"
        | "token-plan-cn.xiaomimimo.com"
        | "token-plan-sgp.xiaomimimo.com"
        | "token-plan-ams.xiaomimimo.com" => "mimo",
        _ => "",
    }
}

/// The rows for a model, which is more than one when a vendor publishes the
/// same rates under two billing modes.
fn rows_for(provider: &str, model: &str, currency: &str) -> Vec<&'static OfficialRateRow> {
    let provider = provider.trim().to_lowercase();
    let currency = super::amount::normalize_currency(currency);
    let model = rate_model_for(&provider, model);
    OFFICIAL_RATES
        .iter()
        .filter(|row| row.provider == provider && row.model == model && row.currency == currency)
        .collect()
}

/// The generation in force on `day`: the last one whose date has come. Rows with
/// no dated generation answer with their last.
pub(crate) fn current_index_on(row: &OfficialRateRow, day: &str) -> usize {
    for index in (1..row.rates.len()).rev() {
        let from = row.rates[index].from;
        if from.is_empty() || from <= day {
            return index;
        }
    }
    0
}

/// What a vendor's model costs in a currency today — the off-peak card, which is
/// what a caller charging one rate should quote. A model published under two
/// billing modes quotes the pay-as-you-go rate.
pub fn current_rate(provider: &str, model: &str, currency: &str) -> Option<RateCard> {
    current_rate_on(provider, model, currency, &today_utc())
}

fn current_rate_on(provider: &str, model: &str, currency: &str, day: &str) -> Option<RateCard> {
    for row in rows_for(provider, model, currency) {
        if row.billing_mode == BILLING_MODE_SUBSCRIPTION_EQUIVALENT {
            continue;
        }
        if !row.rates.is_empty() {
            return Some(row.rates[current_index_on(row, day)].base);
        }
    }
    None
}

/// The rates shipped for a model before the current one. A stored price matching
/// one came from this project rather than from its user, so a refresh may replace
/// it; anything else is theirs and is left alone.
pub fn superseded_rates(provider: &str, model: &str, currency: &str) -> Vec<RateCard> {
    superseded_rates_on(provider, model, currency, &today_utc())
}

fn superseded_rates_on(provider: &str, model: &str, currency: &str, day: &str) -> Vec<RateCard> {
    let mut out = Vec::new();
    for row in rows_for(provider, model, currency) {
        if row.billing_mode == BILLING_MODE_SUBSCRIPTION_EQUIVALENT || row.rates.len() < 2 {
            continue;
        }
        out.extend(
            row.rates[..current_index_on(row, day)]
                .iter()
                .map(|earlier| earlier.base),
        );
    }
    out
}

/// Whether `card` is a rate this project has shipped for the model in the card's
/// own currency: any generation, its off-peak or its peak card. A card that is
/// none of them is the user's, or damaged.
pub fn is_official_card(provider: &str, model: &str, card: &RateCard) -> bool {
    for row in rows_for(provider, model, card.currency) {
        if row.billing_mode == BILLING_MODE_SUBSCRIPTION_EQUIVALENT {
            continue;
        }
        for generation in row.rates {
            if same_card(&generation.base, card)
                || generation.peak.is_some_and(|peak| same_card(&peak, card))
            {
                return true;
            }
        }
    }
    false
}

fn same_card(a: &RateCard, b: &RateCard) -> bool {
    a.cache_hit == b.cache_hit && a.input == b.input && a.output == b.output
}

/// Today in UTC as YYYY-MM-DD, the day a dated generation is read against.
fn today_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default();
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    format!("{year:04}-{month:02}-{day:02}")
}

/// Howard Hinnant's civil_from_days: the UTC calendar date of a day number
/// counted from 1970-01-01.
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deepseek_flash_rate_is_the_generation_in_force() {
        let card = current_rate_on("deepseek", "deepseek-flash", "USD", "2026-12-01").expect("row");
        assert_eq!(
            card,
            RateCard {
                cache_hit: 0.003,
                input: 0.15,
                output: 0.6,
                currency: "USD"
            }
        );
    }

    #[test]
    fn a_dated_generation_only_applies_once_its_day_has_come() {
        let before =
            current_rate_on("google", "gemini-3.8-flash", "USD", "2026-12-31").expect("row");
        assert_eq!(before.input, 0.75);
        let after =
            current_rate_on("google", "gemini-3.8-flash", "USD", "2027-01-01").expect("row");
        assert_eq!(after.input, 1.50);
    }

    #[test]
    fn superseded_rates_are_every_earlier_generation() {
        let old = superseded_rates_on("deepseek", "deepseek-flash", "CNY", "2026-12-01");
        assert_eq!(old.len(), 2);
        assert_eq!(old[0].output, 2.0);
        assert_eq!(old[1].output, 4.5);
        assert!(superseded_rates_on("longcat", "LongCat-2.0", "CNY", "2026-12-01").is_empty());
    }

    #[test]
    fn a_model_under_two_billing_modes_quotes_the_metered_rate() {
        let card = current_rate_on("mimo", "mimo-v2.6-pro", "CNY", "2026-12-01").expect("row");
        assert_eq!(card.cache_hit, 0.025);
        assert_eq!(rows_for("mimo", "mimo-v2.6-pro", "CNY").len(), 2);
    }

    #[test]
    fn a_retired_name_bills_at_the_model_that_replaced_it() {
        assert_eq!(
            rate_model_for("deepseek", "deepseek-v4-flash"),
            "deepseek-flash"
        );
        assert_eq!(
            rate_model_for("deepseek", " deepseek-v4-flash-vision-exp "),
            "deepseek-flash"
        );
        assert_eq!(rate_model_for("mimo", "mimo-v2-pro"), "mimo-v2.5-pro");
        assert_eq!(rate_model_for("mimo", "mimo-v2-omni"), "mimo-v2.5");
        assert_eq!(rate_model_for("mimo", "mimo-v2.5"), "mimo-v2.5");
        assert_eq!(
            rate_model_for("google", "gemini-3.8-flash"),
            "gemini-3.8-flash"
        );
        let flash = current_rate_on("deepseek", "deepseek-flash", "USD", "2026-12-01");
        let retired = current_rate_on("deepseek", "deepseek-v4-flash", "USD", "2026-12-01");
        assert_eq!(flash, retired);
        assert_eq!(retired_deepseek_flash_models().len(), 2);
    }

    #[test]
    fn a_vendor_publishing_one_currency_leaves_no_choice() {
        assert_eq!(default_currency("mimo"), "CNY");
        assert_eq!(default_currency("google"), "USD");
        // LongCat publishes both, so an entry that never chose has no answer.
        assert_eq!(default_currency("longcat"), "USD");
        assert_eq!(default_currency("deepseek"), "USD");
        assert_eq!(default_currency("nobody"), "USD");
    }

    #[test]
    fn an_official_endpoint_is_matched_by_host_only() {
        assert_eq!(official_provider_for_host("api.deepseek.com"), "deepseek");
        assert_eq!(official_provider_for_host("API.LongCat.Chat"), "longcat");
        assert_eq!(
            official_provider_for_host("token-plan-ams.xiaomimimo.com"),
            "mimo"
        );
        assert_eq!(official_provider_for_host("relay.example.com"), "");
    }

    #[test]
    fn an_official_card_is_any_generation_off_peak_or_peak() {
        let shipped = RateCard {
            cache_hit: 0.10,
            input: 3.0,
            output: 9.0,
            currency: "CNY",
        };
        assert!(is_official_card("deepseek", "deepseek-flash", &shipped));
        let current =
            current_rate_on("deepseek", "deepseek-flash", "CNY", "2026-12-01").expect("row");
        assert!(is_official_card("deepseek", "deepseek-flash", &current));
        let chosen = RateCard {
            cache_hit: 0.01,
            input: 0.5,
            output: 1.0,
            currency: "CNY",
        };
        assert!(!is_official_card("deepseek", "deepseek-flash", &chosen));
    }

    #[test]
    fn currency_aliases_and_whitespace_reach_the_same_row() {
        assert_eq!(
            current_rate_on("DeepSeek", "deepseek-v4-pro", "usd", "2026-12-01").map(|c| c.currency),
            Some("USD")
        );
        assert_eq!(
            current_rate_on("deepseek", "deepseek-v4-pro", "¥", "2026-12-01").map(|c| c.currency),
            Some("CNY")
        );
        assert_eq!(
            current_rate_on("deepseek", "deepseek-v4-pro", "EUR", "2026-12-01"),
            None
        );
    }

    #[test]
    fn a_row_with_no_dated_generation_reads_against_today() {
        let stamp = today_utc();
        let bytes = stamp.as_bytes();
        assert_eq!(bytes.len(), 10);
        assert!(bytes[..4].iter().all(u8::is_ascii_digit));
        assert_eq!(&stamp[4..5], "-");
        assert_eq!(&stamp[7..8], "-");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(20_568), (2026, 4, 25));
    }

    #[test]
    fn the_price_book_carries_every_vendor_generation_in_order() {
        assert_eq!(OFFICIAL_RATES.len(), 20);
        for (vendor, rows) in [("deepseek", 4), ("longcat", 2), ("google", 4), ("mimo", 10)] {
            let held = OFFICIAL_RATES
                .iter()
                .filter(|row| row.provider == vendor)
                .count();
            assert_eq!(held, rows, "{vendor}");
        }
        assert_eq!(OFFICIAL_RATES[0].rates.len(), 3);
        assert_eq!(OFFICIAL_RATES[0].rates[2].base.output, 4.0);
        assert_eq!(OFFICIAL_RATES[0].checked_on, "2026-09-13");
        assert_eq!(OFFICIAL_RATES[4].notes, "launch_discount_no_end_date");
    }
}
