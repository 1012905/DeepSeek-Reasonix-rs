//! Fixed-point money: the amounts a usage record is priced by.
//!
//! An amount is a decimal magnitude in 1e-9 units of its currency, so a
//! per-token rate keeps its precision without a float ever touching a total.

/// Fixed-point currency magnitude in 1e-9 units of the currency.
pub type Amount = i64;

/// The fractional digits an amount carries.
pub const AMOUNT_SCALE: i64 = 1_000_000_000;

/// The zero amount.
pub const ZERO: Amount = 0;

/// Saturating addition on fixed-point magnitudes (Go `Amount.Add`). Money is
/// never allowed to wrap: a total that leaves the i64 range clamps at the
/// boundary rather than wrapping around.
pub fn add_saturating(a: Amount, b: Amount) -> Amount {
    a.saturating_add(b)
}

/// Renders a fixed-point magnitude as its decimal string (Go `Amount.String`):
/// the integer part plus up to nine fractional digits, trailing zeros and the
/// trailing dot trimmed, no float anywhere in the conversion.
pub fn format_amount(a: Amount) -> String {
    if a == 0 {
        return "0".to_owned();
    }
    let negative = a < 0;
    let magnitude = a.unsigned_abs();
    let whole = magnitude / AMOUNT_SCALE as u64;
    let fraction = magnitude % AMOUNT_SCALE as u64;
    let sign = if negative { "-" } else { "" };
    if fraction == 0 {
        return format!("{sign}{whole}");
    }
    let fraction_text = format!("{fraction:09}");
    let trimmed = fraction_text.trim_end_matches('0');
    format!("{sign}{whole}.{trimmed}")
}

/// The billing mode of a quote made from a plan's API-priced equivalent.
pub const BILLING_MODE_SUBSCRIPTION_EQUIVALENT: &str = "subscription_equivalent";

/// Parses a decimal amount string. An empty or unparseable amount is `None`:
/// a missing total beats a wrong one.
pub fn parse_amount(raw: &str) -> Option<Amount> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let (negative, digits) = match text.as_bytes()[0] {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let (mantissa, exponent) = split_number(digits)?;
    if mantissa == 0 {
        return Some(0);
    }
    let scaled = scale(mantissa, exponent)?;
    let amount = if negative { -scaled } else { scaled };
    Some(amount.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
}

/// Splits a decimal number into its integer mantissa and its power of ten.
/// A mantissa longer than 38 digits is rejected: no rate card carries one,
/// and the multiplication below would overflow.
fn split_number(digits: &str) -> Option<(i128, i32)> {
    let (mantissa, exponent) = match digits.find(['e', 'E']) {
        Some(at) => {
            let exponent: i32 = digits[at + 1..].parse().ok()?;
            (&digits[..at], exponent)
        }
        None => (digits, 0),
    };
    let (whole, fraction) = match mantissa.find('.') {
        Some(at) => (&mantissa[..at], &mantissa[at + 1..]),
        None => (mantissa, ""),
    };
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    if !whole.bytes().all(|b| b.is_ascii_digit()) || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let joined = format!("{whole}{fraction}");
    if joined.is_empty() || joined.len() > 38 {
        return None;
    }
    let value: i128 = joined.parse().ok()?;
    Some((value, exponent - fraction.len() as i32))
}

/// Scales a mantissa by 1e9 and the exponent, rounding half away from zero.
fn scale(mantissa: i128, exponent: i32) -> Option<i128> {
    let shift = exponent + 9;
    if shift >= 0 {
        let factor = 10i128.checked_pow(shift as u32)?;
        return mantissa.checked_mul(factor);
    }
    let divisor = 10i128.checked_pow((-shift) as u32)?;
    let quotient = mantissa / divisor;
    let remainder = mantissa % divisor;
    let doubled = remainder.saturating_mul(2).abs();
    if doubled >= divisor {
        Some(quotient + if mantissa < 0 { -1 } else { 1 })
    } else {
        Some(quotient)
    }
}

/// Maps symbols and aliases to ISO-4217 codes when known; unknown
/// three-letter codes pass through uppercased, empty stays empty.
pub fn normalize_currency(currency: &str) -> String {
    let value = currency.trim();
    if value.is_empty() {
        return String::new();
    }
    match value.to_ascii_uppercase().as_str() {
        "CNY" | "RMB" | "CNH" | "YUAN" | "RENMINBI" => return "CNY".to_owned(),
        "USD" | "US$" | "DOLLAR" | "DOLLARS" => return "USD".to_owned(),
        "EUR" | "EURO" | "EUROS" => return "EUR".to_owned(),
        "GBP" | "POUND" | "POUNDS" | "STERLING" => return "GBP".to_owned(),
        "JPY" | "YEN" => return "JPY".to_owned(),
        _ => {}
    }
    match value {
        "¥" | "￥" => return "CNY".to_owned(),
        "$" => return "USD".to_owned(),
        "€" => return "EUR".to_owned(),
        "£" => return "GBP".to_owned(),
        _ => {}
    }
    if value.len() == 3 && value.chars().all(|c| c.is_ascii_alphabetic()) {
        return value.to_ascii_uppercase();
    }
    value.to_owned()
}

/// A compact display symbol for an ISO code or a symbol. An unknown code of
/// three letters gets the code plus a space; anything else keeps what it said.
pub fn currency_symbol(currency: &str) -> String {
    let code = normalize_currency(currency);
    match code.as_str() {
        "CNY" | "JPY" => "¥".to_owned(),
        "USD" => "$".to_owned(),
        "EUR" => "€".to_owned(),
        "GBP" => "£".to_owned(),
        "" => "¥".to_owned(),
        _ if code.len() == 3 => format!("{code} "),
        _ => currency.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_parse_into_fixed_point_units() {
        assert_eq!(parse_amount("1"), Some(1_000_000_000));
        assert_eq!(parse_amount("0.5"), Some(500_000_000));
        assert_eq!(parse_amount("-0.000000001"), Some(-1));
        assert_eq!(parse_amount(" 1.25 "), Some(1_250_000_000));
        assert_eq!(parse_amount(""), None);
        assert_eq!(parse_amount("   "), None);
        assert_eq!(parse_amount("abc"), None);
        assert_eq!(parse_amount("1.2.3"), None);
    }

    #[test]
    fn a_half_rounds_away_from_zero() {
        assert_eq!(parse_amount("0.0000000005"), Some(1));
        assert_eq!(parse_amount("-0.0000000005"), Some(-1));
        assert_eq!(parse_amount("0.0000000004"), Some(0));
    }

    #[test]
    fn currencies_normalize_to_their_codes() {
        assert_eq!(normalize_currency("cny"), "CNY");
        assert_eq!(normalize_currency("¥"), "CNY");
        assert_eq!(normalize_currency("$"), "USD");
        assert_eq!(normalize_currency("eur"), "EUR");
        assert_eq!(normalize_currency(""), "");
        assert_eq!(normalize_currency("xbt"), "XBT");
    }

    #[test]
    fn symbols_fold_the_known_currencies_and_pass_the_rest_through() {
        assert_eq!(currency_symbol("CNY"), "¥");
        assert_eq!(currency_symbol("yuan"), "¥");
        assert_eq!(currency_symbol("usd"), "$");
        assert_eq!(currency_symbol("JPY"), "¥");
        assert_eq!(currency_symbol(""), "¥");
        assert_eq!(currency_symbol("xbt"), "XBT ");
        // A spelling no alias covers is not a known code, so it keeps its own text.
        assert_eq!(currency_symbol("人民币"), "人民币");
    }
}
