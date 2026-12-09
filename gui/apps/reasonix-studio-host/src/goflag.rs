//! The one piece of Go's `flag` package both flag sets read the same way
//! (docs/contracts/host.md §1.2): an integer value.

/// Go `strconv.ParseInt(s, 0, 64)`: a base prefix is honoured, and a leading
/// zero alone means octal. A bare prefix and an empty remainder are invalid.
pub fn parse_int(text: &str) -> Option<i64> {
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (radix, digits) = if let Some(digits) = rest.strip_prefix("0x").or(rest.strip_prefix("0X"))
    {
        (16, digits)
    } else if let Some(digits) = rest.strip_prefix("0b").or(rest.strip_prefix("0B")) {
        (2, digits)
    } else if let Some(digits) = rest.strip_prefix("0o").or(rest.strip_prefix("0O")) {
        (8, digits)
    } else if rest.len() > 1 && rest.starts_with('0') {
        (8, &rest[1..])
    } else {
        (10, rest)
    };
    if digits.is_empty() {
        return None;
    }
    let magnitude = i64::from_str_radix(digits, radix).ok()?;
    Some(if negative { -magnitude } else { magnitude })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_base_prefix_is_honoured_like_go() {
        assert_eq!(parse_int("42"), Some(42));
        assert_eq!(parse_int("0x10"), Some(16));
        assert_eq!(parse_int("010"), Some(8));
        assert_eq!(parse_int("0b101"), Some(5));
        assert_eq!(parse_int("0o17"), Some(15));
        assert_eq!(parse_int("+7"), Some(7));
        assert_eq!(parse_int("-0x10"), Some(-16));
        assert_eq!(parse_int("0"), Some(0));
    }

    #[test]
    fn a_bare_prefix_or_a_foreign_digit_is_no_value() {
        for text in ["", "0x", "0b", "0o", "1.5", "zero", " 7"] {
            assert_eq!(parse_int(text), None, "{text}");
        }
    }
}
