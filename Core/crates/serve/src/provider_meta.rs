//! The provider descriptor a runtime is built from (Go `boot.descriptorFor`
//! + `provider.Descriptor` → `AgentConfig.Pricing`).
//!
//! One entry, one model: the descriptor carries the non-sensitive catalog
//! metadata (price currency and per-million rates) and nothing about the
//! endpoint or credential.

use reasonix_config::ProviderEntry;
use reasonix_contract::pricing::rates::RateCard;
use reasonix_provider::Descriptor;

/// The job one configured provider kind answers (Go `config.AnswersFor`).
pub fn answers_for_kind(kind: &str) -> reasonix_contract::provider::Answers {
    reasonix_contract::provider::answers_for_kind(kind)
}

/// The descriptor for one resolved model of `entry` (Go `descriptorFor`).
pub fn descriptor_for(entry: &ProviderEntry, model: &str) -> Descriptor {
    let price = entry.price_for_model(model);
    Descriptor {
        reference: format!("{}/{}", entry.name, model),
        display_name: entry.name.clone(),
        model: model.to_owned(),
        context_window: entry
            .model_overrides
            .get(model)
            .map(|over| over.context_window)
            .filter(|window| *window > 0)
            .unwrap_or(entry.context_window) as i32,
        pricing_currency: price
            .as_ref()
            .map(|p| reasonix_contract::pricing::amount::normalize_currency(&p.currency))
            .filter(|currency| !currency.is_empty())
            .unwrap_or_else(|| entry.provider_billing_currency()),
        cache_hit_per_million: price.as_ref().map(|p| p.cache_hit).unwrap_or(0.0),
        input_per_million: price.as_ref().map(|p| p.input).unwrap_or(0.0),
        output_per_million: price.as_ref().map(|p| p.output).unwrap_or(0.0),
        tools: true,
        ..Descriptor::default()
    }
}

/// The rate card a descriptor's price becomes (Go: `AgentConfig.Pricing =
/// entry.Price`). A card with no rate at all is not a price: quotes stay
/// unpriced rather than claiming zero. The contract's card carries a
/// `'static` currency, so a currency outside the five the contract names
/// keeps the quote unpriced instead of printing a number in the wrong unit.
pub fn rate_card_for(descriptor: &Descriptor) -> Option<RateCard> {
    if descriptor.cache_hit_per_million <= 0.0
        && descriptor.input_per_million <= 0.0
        && descriptor.output_per_million <= 0.0
    {
        return None;
    }
    Some(RateCard {
        cache_hit: descriptor.cache_hit_per_million,
        input: descriptor.input_per_million,
        output: descriptor.output_per_million,
        currency: static_currency(&descriptor.pricing_currency),
    })
}

/// The contract's `RateCard` stores a `'static` currency (its official tables
/// are consts). The five codes `normalize_currency` folds are the ones this
/// build can print; every other spelling keeps the quote unpriced.
pub(crate) fn static_currency(raw: &str) -> &'static str {
    match reasonix_contract::pricing::amount::normalize_currency(raw).as_str() {
        "CNY" => "CNY",
        "USD" => "USD",
        "EUR" => "EUR",
        "GBP" => "GBP",
        "JPY" => "JPY",
        _ => "",
    }
}

/// The declared balance shape, else the one the vendor host implies.
pub fn wallet_format(url: &str, declared: &str) -> String {
    let declared = declared.trim();
    if !declared.is_empty() {
        return declared.to_owned();
    }
    let host = reasonix_contract::provider::url_host(url).unwrap_or_default();
    match host.as_str() {
        "api.deepseek.com" => "deepseek".to_owned(),
        "api.moonshot.cn" | "api.moonshot.ai" => "moonshot".to_owned(),
        "openrouter.ai" => "openrouter".to_owned(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_config::provider::Pricing;

    fn entry(price: Option<Pricing>, currency: &str) -> ProviderEntry {
        let mut entry = ProviderEntry::default();
        entry.name = "vendor".to_owned();
        entry.kind = "openai".to_owned();
        entry.base_url = "https://api.vendor.example/v1".to_owned();
        entry.model = "m".to_owned();
        entry.price = price;
        entry.billing_currency = currency.to_owned();
        entry
    }

    #[test]
    fn the_descriptor_carries_the_entrys_price_for_the_selected_model() {
        let d = descriptor_for(
            &entry(
                Some(Pricing {
                    cache_hit: 0.1,
                    input: 1.0,
                    output: 2.0,
                    currency: "CNY".to_owned(),
                    ..Default::default()
                }),
                "CNY",
            ),
            "m",
        );
        assert_eq!(d.reference, "vendor/m");
        assert_eq!(d.pricing_currency, "CNY");
        assert_eq!(d.input_per_million, 1.0);
        assert_eq!(d.output_per_million, 2.0);
    }

    #[test]
    fn a_price_becomes_a_card_in_a_currency_the_contract_can_print() {
        let d = descriptor_for(
            &entry(
                Some(Pricing {
                    cache_hit: 0.1,
                    input: 1.0,
                    output: 2.0,
                    currency: "¥".to_owned(),
                    ..Default::default()
                }),
                "CNY",
            ),
            "m",
        );
        let card = rate_card_for(&d).expect("a card");
        assert_eq!(card.currency, "CNY");
        assert_eq!(card.input, 1.0);
    }

    #[test]
    fn no_rate_is_no_card() {
        let d = descriptor_for(&entry(None, ""), "m");
        assert_eq!(rate_card_for(&d), None);
    }

    /// The per-model override is what `/context/window` writes: it wins over
    /// the entry's window for the model it names, and a zero override is not a
    /// declaration (the entry's window stands).
    #[test]
    fn a_model_override_carries_the_context_window_for_that_model() {
        let mut e = entry(None, "");
        e.context_window = 128_000;
        e.model_overrides.insert(
            "m".to_owned(),
            reasonix_config::ProviderModelOverride {
                context_window: 4_096,
                ..Default::default()
            },
        );
        assert_eq!(descriptor_for(&e, "m").context_window, 4_096);

        e.model_overrides.insert(
            "m".to_owned(),
            reasonix_config::ProviderModelOverride::default(),
        );
        assert_eq!(
            descriptor_for(&e, "m").context_window,
            128_000,
            "a zero declaration leaves the entry's window standing"
        );

        e.model_overrides.insert(
            "other".to_owned(),
            reasonix_config::ProviderModelOverride {
                context_window: 4_096,
                ..Default::default()
            },
        );
        assert_eq!(
            descriptor_for(&e, "m").context_window,
            128_000,
            "another model's override does not move this model"
        );
    }

    /// The five codes the contract prints survive the descriptor round trip,
    /// including the symbols the config files use.
    #[test]
    fn every_printable_currency_keeps_its_code() {
        for (raw, expected) in [
            ("CNY", "CNY"),
            ("USD", "USD"),
            ("EUR", "EUR"),
            ("GBP", "GBP"),
            ("JPY", "JPY"),
            ("\u{a5}", "CNY"),
            ("\u{ffe5}", "CNY"),
            ("$", "USD"),
            ("\u{20ac}", "EUR"),
            ("\u{a3}", "GBP"),
        ] {
            let mut e = entry(None, "");
            e.price = Some(Pricing {
                input: 1.0,
                currency: raw.to_owned(),
                ..Default::default()
            });
            let card = rate_card_for(&descriptor_for(&e, "m")).expect("a priced card");
            assert_eq!(card.currency, expected, "currency {raw}");
        }
    }

    /// A currency outside the five the contract names keeps the quote unpriced
    /// rather than printing a number in the wrong unit.
    #[test]
    fn an_unprintable_currency_keeps_the_quote_unpriced() {
        let e = entry(
            Some(Pricing {
                input: 1.0,
                currency: "AUD".to_owned(),
                ..Default::default()
            }),
            "AUD",
        );
        let d = descriptor_for(&e, "m");
        assert_eq!(d.pricing_currency, "AUD");
        let card = rate_card_for(&d).expect("a card");
        assert_eq!(card.currency, "");
        assert_eq!(card.input, 1.0);
    }

    #[test]
    fn the_wallet_shape_falls_back_to_the_vendor_host() {
        assert_eq!(
            wallet_format("https://api.deepseek.com/user/balance", ""),
            "deepseek"
        );
        assert_eq!(
            wallet_format("https://api.moonshot.cn/v1/users/me/balance", ""),
            "moonshot"
        );
        assert_eq!(
            wallet_format("https://relay.example/v1", ""),
            "",
            "a relay declares its shape; its own domain implies none"
        );
        assert_eq!(
            wallet_format("https://relay.example/v1", "openrouter"),
            "openrouter"
        );
    }
}
