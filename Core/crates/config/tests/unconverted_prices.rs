//! `Config::unconverted_prices` and the pinned currency it reads, driven through
//! the crate's public surface (Go `unconverted_prices.go`, `billing.go`).

use reasonix_config::Config;
use reasonix_config::pricing::UnconvertedPrice;
use reasonix_config::provider::{Pricing, ProviderEntry, official_provider_kind};

fn price(cache_hit: f64, input: f64, output: f64, currency: &str) -> Pricing {
    Pricing {
        cache_hit,
        input,
        output,
        currency: currency.to_owned(),
        ..Pricing::default()
    }
}

fn vendor(models: &[&str], held: Option<Pricing>) -> ProviderEntry {
    let mut entry = ProviderEntry::default();
    entry.name = "deepseek".to_owned();
    entry.base_url = "https://api.deepseek.com".to_owned();
    entry.model = models.first().copied().unwrap_or_default().to_owned();
    entry.models = models.iter().map(|model| (*model).to_owned()).collect();
    entry.price = held;
    entry
}

fn with_display(display: &str, entries: Vec<ProviderEntry>) -> Config {
    let mut cfg = Config::default();
    cfg.billing.display_currency = display.to_owned();
    cfg.providers = entries;
    cfg
}

fn finding(model: &str, currency: &str) -> UnconvertedPrice {
    UnconvertedPrice {
        provider: "deepseek".to_owned(),
        model: model.to_owned(),
        currency: currency.to_owned(),
    }
}

#[test]
fn auto_answers_nothing_at_all() {
    let held = price(0.02, 1.0, 5.0, "CNY");
    let auto = with_display(
        "auto",
        vec![vendor(&["deepseek-flash"], Some(held.clone()))],
    );
    assert_eq!(auto.display_currency_pref(), "");
    assert!(auto.unconverted_prices().is_empty());
    let unstated = with_display("", vec![vendor(&["deepseek-flash"], Some(held))]);
    assert_eq!(unstated.display_currency_pref(), "");
    assert!(unstated.unconverted_prices().is_empty());
}

#[test]
fn a_card_already_in_the_pinned_currency_is_not_a_finding() {
    let held = price(0.02, 1.0, 5.0, "RMB");
    let pinned = with_display("CNY", vec![vendor(&["deepseek-flash"], Some(held.clone()))]);
    assert_eq!(pinned.unconverted_prices().len(), 0);
    let spelled = with_display("rmb", vec![vendor(&["deepseek-flash"], Some(held))]);
    assert_eq!(spelled.display_currency_pref(), "CNY");
    assert!(spelled.unconverted_prices().is_empty());
}

#[test]
fn an_official_rate_in_another_currency_is_not_a_finding() {
    let current = price(0.02, 1.0, 4.0, "CNY");
    let peak = price(0.04, 2.0, 8.0, "CNY");
    let superseded = price(0.05, 1.5, 4.5, "CNY");
    let base = price(0.003, 0.15, 0.6, "USD");
    let cases = [current, peak, superseded];
    for held in cases {
        let cfg = with_display("USD", vec![vendor(&["deepseek-flash"], Some(held))]);
        assert!(cfg.unconverted_prices().is_empty());
    }
    let other_way = with_display("CNY", vec![vendor(&["deepseek-flash"], Some(base))]);
    assert!(other_way.unconverted_prices().is_empty());
}

#[test]
fn a_custom_card_in_another_currency_is_exactly_one_finding() {
    let held = price(0.02, 1.0, 5.0, "RMB");
    let cfg = with_display("USD", vec![vendor(&["deepseek-flash"], Some(held))]);
    assert_eq!(
        cfg.unconverted_prices(),
        vec![finding("deepseek-flash", "CNY")]
    );
}

#[test]
fn an_endpoint_that_is_not_a_vendor_s_own_is_never_measured() {
    let held = price(0.02, 1.0, 5.0, "CNY");
    let mut relay = vendor(&["deepseek-flash"], Some(held));
    relay.name = "relay".to_owned();
    relay.base_url = "https://relay.example.test".to_owned();
    assert_eq!(official_provider_kind(&relay), "");
    let cfg = with_display("USD", vec![relay]);
    assert!(cfg.unconverted_prices().is_empty());
}

#[test]
fn a_model_with_no_card_answers_nothing() {
    let mut entry = vendor(&["deepseek-flash", "deepseek-v4-pro"], None);
    let held = price(0.02, 1.0, 5.0, "CNY");
    entry.prices.insert("deepseek-flash".to_owned(), held);
    let cfg = with_display("USD", vec![entry]);
    assert_eq!(
        cfg.unconverted_prices(),
        vec![finding("deepseek-flash", "CNY")]
    );
}

#[test]
fn a_model_name_with_surrounding_space_reaches_the_row_trimmed() {
    let mut entry = vendor(&["  deepseek-flash  "], None);
    let held = price(0.02, 1.0, 5.0, "CNY");
    entry.prices.insert("deepseek-flash".to_owned(), held);
    let cfg = with_display("USD", vec![entry]);
    assert_eq!(
        cfg.unconverted_prices(),
        vec![finding("deepseek-flash", "CNY")]
    );
}

#[test]
fn findings_follow_provider_order_then_model_order() {
    let mut first = vendor(&["m-one", "m-two"], None);
    first.name = "first".to_owned();
    first
        .prices
        .insert("m-one".to_owned(), price(0.004, 0.2, 0.8, "USD"));
    first
        .prices
        .insert("m-two".to_owned(), price(1.0, 2.0, 3.0, "$"));
    let mut second = vendor(&["m-three"], Some(price(0.005, 0.25, 1.0, "usd")));
    second.name = "second".to_owned();
    let cfg = with_display("CNY", vec![first, second]);
    let found = cfg.unconverted_prices();
    let pairs: Vec<(&str, &str, &str)> = found
        .iter()
        .map(|row| {
            (
                row.provider.as_str(),
                row.model.as_str(),
                row.currency.as_str(),
            )
        })
        .collect();
    let expected = vec![
        ("first", "m-one", "USD"),
        ("first", "m-two", "USD"),
        ("second", "m-three", "USD"),
    ];
    assert_eq!(pairs, expected);
}

#[test]
fn the_legacy_desktop_currency_still_pins_the_display_and_billing_wins() {
    let held = price(0.004, 0.2, 0.8, "USD");
    let mut legacy = with_display("", vec![vendor(&["deepseek-flash"], Some(held.clone()))]);
    legacy.desktop.currency = "rmb".to_owned();
    assert_eq!(legacy.display_currency_pref(), "CNY");
    assert_eq!(
        legacy.unconverted_prices(),
        vec![finding("deepseek-flash", "USD")]
    );
    legacy.billing.display_currency = "USD".to_owned();
    assert_eq!(legacy.display_currency_pref(), "USD");
    assert!(legacy.unconverted_prices().is_empty());
}

#[test]
fn a_non_chat_model_s_card_is_not_a_finding() {
    let mut entry = vendor(&["deepseek-v4-pro", "text-embedding-3-small"], None);
    entry
        .prices
        .insert("deepseek-v4-pro".to_owned(), price(0.02, 1.0, 5.0, "RMB"));
    entry.prices.insert(
        "text-embedding-3-small".to_owned(),
        price(0.05, 0.5, 2.0, "RMB"),
    );
    // The filter, not the card, drops the second row: both cards are foreign.
    assert_eq!(
        entry.model_list(),
        vec![
            "deepseek-v4-pro".to_owned(),
            "text-embedding-3-small".to_owned()
        ]
    );
    assert_eq!(entry.chat_model_list(), vec!["deepseek-v4-pro".to_owned()]);
    let cfg = with_display("USD", vec![entry]);
    assert_eq!(
        cfg.unconverted_prices(),
        vec![finding("deepseek-v4-pro", "CNY")]
    );
}

#[test]
fn the_pinned_currency_and_the_stored_card_decode_from_one_document() {
    let text = "[billing]\ndisplay_currency = \"USD\"\n[[providers]]\nname = \"deepseek\"\nbase_url = \"https://api.deepseek.com\"\nmodel = \"deepseek-flash\"\n[providers.price]\ncache_hit = 0.02\ninput = 1.0\noutput = 5.0\ncurrency = \"RMB\"\n";
    let cfg: Config = toml::from_str(text).expect("config document decodes");
    assert_eq!(cfg.display_currency_pref(), "USD");
    assert_eq!(
        cfg.unconverted_prices(),
        vec![finding("deepseek-flash", "CNY")]
    );
}
