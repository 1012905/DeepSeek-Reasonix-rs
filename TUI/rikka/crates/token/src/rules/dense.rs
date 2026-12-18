use crate::rules::prose::{number_cost, word_cost};

/// Returns the byte end of a dense atom starting at `start`, if one is present.
///
/// Dense atoms are URLs, paths, UUIDs, JWTs and long base64/hex runs. They are
/// detected before ordinary word/number splitting so their token density is not
/// diluted by punctuation boundaries.
#[inline(always)]
pub(crate) fn match_end(text: &str, start: usize) -> Option<usize> {
    let rest = &text[start..];
    if rest.is_empty() || !is_dense_candidate(rest) {
        return None;
    }
    if start > 0 {
        let prev = text[..start].chars().next_back()?;
        if !rest.starts_with('%') && (prev.is_alphanumeric() || prev == '_') {
            return None;
        }
    }

    url_end(rest)
        .or_else(|| uuid_end(rest))
        .or_else(|| jwt_end(rest))
        .or_else(|| path_end(rest))
        .or_else(|| version_end(rest))
        .or_else(|| numeric_end(rest))
        .or_else(|| percent_end(rest))
        .or_else(|| hex_end(rest))
        .or_else(|| base64_end(rest))
        .map(|length| start + length)
}

pub(crate) fn cost(text: &str) -> u64 {
    if url_end(text).is_some() {
        url_cost(text)
    } else if uuid_end(text).is_some() {
        18_000
    } else if jwt_end(text).is_some() {
        jwt_cost(text)
    } else if path_end(text).is_some() {
        path_cost(text)
    } else if version_end(text).is_some() {
        numeric_cost(&text[1..]).saturating_add(1000)
    } else if numeric_end(text).is_some() {
        numeric_cost(text)
    } else if percent_end(text).is_some() {
        (text.len() as u64 / 3) * 1000
    } else if hex_end(text).is_some() {
        let digits = text
            .strip_prefix("0x")
            .or_else(|| text.strip_prefix("0X"))
            .or_else(|| text.strip_prefix('#'))
            .unwrap_or(text);
        (digits.len() as u64).saturating_mul(10).div_ceil(16) * 1000
    } else if base64_end(text).is_some() {
        base64_cost(text)
    } else {
        0
    }
}

/// Cheap gate before the per-kind probes. Most prose words fail here, which
/// keeps dense detection off the hot path for ordinary text.
#[inline]
fn is_dense_candidate(rest: &str) -> bool {
    let Some(first) = rest.as_bytes().first().copied() else {
        return false;
    };
    if first == b'#' {
        let bytes = rest.as_bytes();
        return bytes.len() >= 9 && bytes[1..9].iter().all(u8::is_ascii_hexdigit);
    }
    if matches!(first, b'/' | b'\\' | b'%') || first.is_ascii_digit() {
        return true;
    }
    if first.is_ascii_alphabetic()
        && rest.as_bytes().get(1) == Some(&b':')
        && matches!(rest.as_bytes().get(2), Some(b'\\' | b'/'))
    {
        return true;
    }
    if is_long_atom_run(rest) {
        return true;
    }
    match first {
        b'h' | b'H' => {
            rest.get(..8)
                .is_some_and(|head| head.eq_ignore_ascii_case("https://"))
                || rest
                    .get(..7)
                    .is_some_and(|head| head.eq_ignore_ascii_case("http://"))
        }
        b'f' | b'F' => {
            rest.get(..6)
                .is_some_and(|head| head.eq_ignore_ascii_case("ftp://"))
                || rest
                    .get(..7)
                    .is_some_and(|head| head.eq_ignore_ascii_case("file://"))
        }
        b'e' => rest.starts_with("eyJ"),
        b'v' | b'V' => rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit),
        _ => false,
    }
}

fn is_long_atom_run(rest: &str) -> bool {
    let mut count = 0;
    for byte in rest.as_bytes().iter().copied().take(24) {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=' | b'-' | b'_') {
            count += 1;
        } else {
            break;
        }
    }
    count >= 24
}

fn url_end(rest: &str) -> Option<usize> {
    let scheme_len = if rest
        .get(..8)
        .is_some_and(|head| head.eq_ignore_ascii_case("https://"))
    {
        8
    } else if rest
        .get(..7)
        .is_some_and(|head| head.eq_ignore_ascii_case("http://"))
    {
        7
    } else if rest
        .get(..6)
        .is_some_and(|head| head.eq_ignore_ascii_case("ftp://"))
    {
        6
    } else if rest
        .get(..7)
        .is_some_and(|head| head.eq_ignore_ascii_case("file://"))
    {
        7
    } else {
        return None;
    };

    let mut end = rest.len();
    for (index, ch) in rest.char_indices() {
        if ch.is_whitespace() || matches!(ch, '"' | '\'' | '<' | '>' | '`') {
            end = index;
            break;
        }
    }
    trim_trailing(rest, &mut end, ".,;:!?)]}");
    (end > scheme_len).then_some(end)
}

fn uuid_end(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    if bytes.len() < 36 {
        return None;
    }
    for (index, byte) in bytes[..36].iter().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if *byte != b'-' {
                return None;
            }
        } else if !byte.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(36)
}

fn jwt_end(rest: &str) -> Option<usize> {
    if !rest.starts_with("eyJ") {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut index = 0;
    let mut dots = 0;
    let mut segment = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'.' => {
                if segment < 8 {
                    return None;
                }
                dots += 1;
                segment = 0;
                index += 1;
            }
            byte if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') => {
                segment += 1;
                index += 1;
            }
            _ => break,
        }
    }
    (dots == 2 && segment >= 8).then_some(index)
}

fn path_end(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let posix = rest.starts_with('/') && !rest.starts_with("//") && !rest.starts_with("/*");
    if !drive && !posix {
        return None;
    }

    let mut end = rest.len();
    for (index, ch) in rest.char_indices() {
        if ch.is_whitespace() || matches!(ch, '"' | '\'' | '`' | '<' | '>') {
            end = index;
            break;
        }
    }
    trim_trailing(rest, &mut end, ".,;:!?)]}");

    if drive {
        return (end > 3).then_some(end);
    }
    let path = &rest[..end];
    (end >= 4 && (path.matches('/').count() >= 2 || path.contains('.'))).then_some(end)
}

fn version_end(rest: &str) -> Option<usize> {
    let first = rest.chars().next()?;
    if !matches!(first, 'v' | 'V') {
        return None;
    }
    numeric_end(&rest[1..]).map(|length| length + 1)
}

fn percent_end(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut index = 0;
    while index + 2 < bytes.len()
        && bytes[index] == b'%'
        && bytes[index + 1].is_ascii_hexdigit()
        && bytes[index + 2].is_ascii_hexdigit()
    {
        index += 3;
    }
    (index > 0).then_some(index)
}

fn numeric_end(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut index = 0;
    let mut dots = 0;
    let mut exponent = false;
    while index < bytes.len() {
        match bytes[index] {
            byte if byte.is_ascii_digit() => index += 1,
            b'.' if dots == 0 && !exponent => {
                dots += 1;
                index += 1;
            }
            b'e' | b'E' if !exponent => {
                exponent = true;
                index += 1;
                if bytes
                    .get(index)
                    .is_some_and(|byte| matches!(byte, b'+' | b'-'))
                {
                    index += 1;
                }
            }
            _ => break,
        }
    }
    let digits = rest[..index].bytes().filter(u8::is_ascii_digit).count();
    ((dots > 0 || exponent) && digits >= 2).then_some(index)
}

fn numeric_cost(text: &str) -> u64 {
    let mut cost = 0;
    let mut start = None;
    for (index, ch) in text.char_indices() {
        if ch.is_ascii_digit() {
            start.get_or_insert(index);
        } else if let Some(from) = start.take() {
            cost += number_cost(&text[from..index]);
        }
    }
    if let Some(from) = start {
        cost += number_cost(&text[from..]);
    }
    let separators = text
        .chars()
        .filter(|ch| matches!(ch, '.' | 'e' | 'E' | '+' | '-'))
        .count() as u64;
    cost + separators * 500
}

fn hex_end(rest: &str) -> Option<usize> {
    let (prefix, start) = if rest.starts_with("0x") || rest.starts_with("0X") {
        (2, 2)
    } else if rest.starts_with('#') {
        (1, 1)
    } else {
        (0, 0)
    };
    let bytes = rest.as_bytes();
    let mut index = start;
    while index < bytes.len() && bytes[index].is_ascii_hexdigit() {
        index += 1;
    }
    let length = index - start;
    let has_digit = bytes[start..index].iter().any(u8::is_ascii_digit);
    (length >= 24 && has_digit || prefix > 0 && length >= 8).then_some(index)
}

fn base64_end(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut index = 0;
    while index < bytes.len()
        && matches!(
            bytes[index],
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' | b'='
        )
    {
        index += 1;
    }
    if index < 24 {
        return None;
    }
    let slice = &rest[..index];
    let has_special = slice.bytes().any(|byte| matches!(byte, b'+' | b'/' | b'='));
    let has_upper = slice.bytes().any(|byte| byte.is_ascii_uppercase());
    let has_lower = slice.bytes().any(|byte| byte.is_ascii_lowercase());
    let has_digit = slice.bytes().any(|byte| byte.is_ascii_digit());
    (has_special || index >= 32 && has_upper && has_lower && has_digit).then_some(index)
}

fn trim_trailing(text: &str, end: &mut usize, trailing: &str) {
    while *end > 0 {
        let ch = text[..*end].chars().next_back().expect("non-empty prefix");
        if trailing.contains(ch) {
            *end -= ch.len_utf8();
        } else {
            break;
        }
    }
}

fn url_cost(text: &str) -> u64 {
    let mut cost = 2000;
    if let Some(scheme_end) = text.find("://") {
        cost += components_cost(&text[..scheme_end], 500);
        cost += components_cost(&text[scheme_end + 3..], 500);
    } else {
        cost += components_cost(text, 500);
    }
    cost
}

fn path_cost(text: &str) -> u64 {
    components_cost(text, 1000)
}

fn jwt_cost(text: &str) -> u64 {
    let mut cost = 0;
    for segment in text.split('.') {
        cost += base64_cost(segment);
        cost += 1000;
    }
    cost
}

fn base64_cost(text: &str) -> u64 {
    (text.len() as u64).saturating_mul(10).div_ceil(18) * 1000
}

fn components_cost(text: &str, separator: u64) -> u64 {
    let mut cost = 0;
    let mut start = None;
    for (index, ch) in text.char_indices() {
        if ch.is_alphanumeric() || ch == '_' {
            start.get_or_insert(index);
        } else {
            if let Some(from) = start.take() {
                cost += component_cost(&text[from..index]);
            }
            cost += separator;
        }
    }
    if let Some(from) = start {
        cost += component_cost(&text[from..]);
    }
    cost
}

fn component_cost(text: &str) -> u64 {
    if text.bytes().all(|byte| byte.is_ascii_digit()) {
        number_cost(text)
    } else {
        word_cost(text)
    }
}

#[cfg(test)]
mod tests {
    use super::match_end;

    #[test]
    fn detects_dense_atoms() {
        assert_eq!(match_end("https://example.com/a?b=1", 0), Some(25));
        assert_eq!(
            match_end("550e8400-e29b-41d4-a716-446655440000", 0),
            Some(36)
        );
        assert_eq!(
            match_end("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.signature123", 0),
            Some("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.signature123".len())
        );
        assert_eq!(match_end("/usr/local/bin/tool", 0), Some(19));
        assert_eq!(
            match_end(
                "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
                0
            ),
            Some(64)
        );
    }

    #[test]
    fn ignores_atoms_inside_words() {
        assert_eq!(match_end("xhttps://example.com", 1), None);
    }
}
