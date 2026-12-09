use chrono::Utc;

use super::model::{
    Activation, FactScope, FactType, Memory, format_memory_time, normalize_galaxy,
    normalize_importance, normalize_subject_key, one_line, present_memory_time, resolve_activation,
};

pub fn render(memory: &Memory, name: &str) -> Vec<u8> {
    let scope = memory.resolved_scope();
    let actual_type = memory.fact_type;
    let routing_type = previous_release_routing_type(actual_type, scope);
    let mut out = String::from("---\n");
    push_optional(&mut out, "id", &memory.id);
    if memory.revision != 0 {
        out.push_str(&format!("revision: {}\n", memory.revision));
    }
    push_time(&mut out, "created_at", memory.created_at);
    push_time(&mut out, "updated_at", memory.updated_at);
    push(&mut out, "name", name);
    let title = one_line(&memory.title);
    if !title.is_empty() {
        push(&mut out, "title", &title);
    }
    push(&mut out, "description", &one_line(&memory.description));
    let keywords = one_line(&memory.keywords);
    if !keywords.is_empty() {
        push(&mut out, "keywords", &keywords);
    }
    let galaxy = normalize_galaxy(&memory.galaxy);
    if !galaxy.is_empty() {
        push(&mut out, "galaxy", &galaxy);
    }
    let importance = normalize_importance(memory.importance);
    if importance != 0 {
        out.push_str(&format!("importance: {importance}\n"));
    }
    if let Some(activation) = memory.activation {
        push(&mut out, "activation", activation.as_str());
    }
    if let Some(volatility) = memory.volatility {
        push(&mut out, "volatility", volatility.as_str());
    }
    let subject = normalize_subject_key(&memory.subject_key);
    if !subject.is_empty() {
        push(&mut out, "subject_key", &subject);
    }
    push_time(&mut out, "expires_at", memory.expires_at);
    push_time(&mut out, "last_verified_at", memory.last_verified_at);
    out.push_str("metadata:\n");
    out.push_str(&format!("  type: {}\n", yaml_string(routing_type.as_str())));
    if routing_type != actual_type {
        out.push_str(&format!(
            "  fact_type: {}\n",
            yaml_string(actual_type.as_str())
        ));
    }
    out.push_str(&format!("  scope: {}\n", yaml_string(scope.as_str())));
    out.push_str("---\n\n");
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(memory.body.trimmed());
    bytes.push(b'\n');
    bytes
}

fn push_optional(out: &mut String, key: &str, value: &str) {
    if !value.is_empty() {
        push(out, key, value);
    }
}

fn push_time(out: &mut String, key: &str, value: Option<chrono::DateTime<Utc>>) {
    if let Some(value) = value.filter(present_memory_time) {
        push(out, key, &format_memory_time(value));
    }
}

fn push(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push_str(": ");
    let scalar = yaml_string(value);
    out.push_str(&scalar);
    if !scalar.ends_with(['\n', '\u{2028}', '\u{2029}']) {
        out.push('\n');
    }
}

fn yaml_string(value: &str) -> String {
    if value.contains('\n') && block_allowed(value) {
        literal_scalar(value)
    } else if resolves_non_string(value) || !single_quoted_allowed(value) {
        double_quoted(value)
    } else if plain_yaml_safe(value) {
        value.to_owned()
    } else {
        single_quoted(value)
    }
}

fn resolves_non_string(value: &str) -> bool {
    matches!(
        value,
        "" | "~"
            | "null"
            | "Null"
            | "NULL"
            | "true"
            | "True"
            | "TRUE"
            | "false"
            | "False"
            | "FALSE"
            | ".nan"
            | ".NaN"
            | ".NAN"
            | ".inf"
            | ".Inf"
            | ".INF"
            | "+.inf"
            | "+.Inf"
            | "+.INF"
            | "-.inf"
            | "-.Inf"
            | "-.INF"
            | "<<"
            | "y"
            | "Y"
            | "yes"
            | "Yes"
            | "YES"
            | "n"
            | "N"
            | "no"
            | "No"
            | "NO"
            | "on"
            | "On"
            | "ON"
            | "off"
            | "Off"
            | "OFF"
    ) || is_number(value)
        || is_base60_float(value)
        || is_timestamp(value)
}

fn is_number(value: &str) -> bool {
    let plain = value.replace('_', "");
    if go_integer_syntax(&plain) {
        return true;
    }
    yaml_float_syntax(&plain)
}

fn go_integer_syntax(value: &str) -> bool {
    let (negative, signed, digits) = match value.as_bytes().first() {
        Some(b'-') => (true, true, &value[1..]),
        Some(b'+') => (false, true, &value[1..]),
        _ => (false, false, value),
    };
    let prefix = digits.get(..2).and_then(|prefix| {
        if prefix.eq_ignore_ascii_case("0x") {
            Some(16)
        } else if prefix.eq_ignore_ascii_case("0o") {
            Some(8)
        } else if prefix.eq_ignore_ascii_case("0b") {
            Some(2)
        } else {
            None
        }
    });
    let (radix, digits) = match prefix {
        Some(radix) => (radix, &digits[2..]),
        None if digits.len() > 1 && digits.starts_with('0') => (8, digits),
        None => (10, digits),
    };
    let limit = if negative { 1_u64 << 63 } else { u64::MAX };
    if let Ok(number) = u64::from_str_radix(digits, radix)
        && number <= limit
        && (!signed || number <= i64::MAX as u64 || negative)
    {
        return true;
    }
    false
}

fn yaml_float_syntax(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = usize::from(bytes.first() == Some(&b'+') || bytes.first() == Some(&b'-'));
    let start = index;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    let integer_digits = index - start;
    let mut fraction_digits = 0;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        fraction_digits = index - start;
    }
    if integer_digits == 0 && fraction_digits == 0 {
        return false;
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == start {
            return false;
        }
    }
    index == bytes.len() && value.parse::<f64>().is_ok_and(|number| number.is_finite())
}

fn is_base60_float(value: &str) -> bool {
    match value.split_once('.') {
        Some((whole, fraction)) => {
            fraction
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'_')
                && has_base60_parts(whole)
        }
        None => has_base60_parts(value),
    }
}

fn has_base60_parts(value: &str) -> bool {
    let value = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut parts = value.split(':');
    let Some(first) = parts.next() else {
        return false;
    };
    if !first.starts_with(|character: char| character.is_ascii_digit())
        || !first
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'_')
    {
        return false;
    }
    let mut count = 0;
    for part in parts {
        if part.is_empty()
            || part.len() > 2
            || !part.bytes().all(|byte| byte.is_ascii_digit())
            || !part.parse::<u8>().is_ok_and(|number| number <= 59)
        {
            return false;
        }
        count += 1;
    }
    count > 0
}

fn is_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 6 || !bytes[..4].iter().all(u8::is_ascii_digit) || bytes[4] != b'-' {
        return false;
    }
    let year = decimal_bytes(&bytes[..4]) as i32;
    let Some((month, mut index)) = timestamp_digits(bytes, 5) else {
        return false;
    };
    if bytes.get(index) != Some(&b'-') {
        return false;
    }
    index += 1;
    let Some((day, mut index)) = timestamp_digits(bytes, index) else {
        return false;
    };
    if !chrono::NaiveDate::from_ymd_opt(year, month, day).is_some() {
        return false;
    }
    if index == bytes.len() {
        return true;
    }
    let separator = bytes[index];
    if !matches!(separator, b'T' | b't' | b' ') {
        return false;
    }
    index += 1;
    let Some((hour, mut index)) = timestamp_digits(bytes, index) else {
        return false;
    };
    if bytes.get(index) != Some(&b':') {
        return false;
    }
    index += 1;
    let Some((minute, mut index)) = timestamp_digits(bytes, index) else {
        return false;
    };
    if bytes.get(index) != Some(&b':') {
        return false;
    }
    index += 1;
    let Some((second, mut index)) = timestamp_digits(bytes, index) else {
        return false;
    };
    if hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    if matches!(bytes.get(index), Some(b'.' | b',')) {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == start {
            return false;
        }
    }
    if separator == b' ' {
        return index == bytes.len();
    }
    if bytes.get(index) == Some(&b'Z') {
        return index + 1 == bytes.len();
    }
    if !matches!(bytes.get(index), Some(b'+' | b'-')) || index + 6 != bytes.len() {
        return false;
    }
    let zone = &bytes[index + 1..];
    zone[..2].iter().all(u8::is_ascii_digit)
        && zone[2] == b':'
        && zone[3..].iter().all(u8::is_ascii_digit)
        && decimal_bytes(&zone[..2]) <= 24
        && decimal_bytes(&zone[3..]) <= 60
}

fn timestamp_digits(bytes: &[u8], start: usize) -> Option<(u32, usize)> {
    let mut end = start;
    while end < bytes.len() && end - start < 2 && bytes[end].is_ascii_digit() {
        end += 1;
    }
    (end > start).then(|| (decimal_bytes(&bytes[start..end]), end))
}

fn decimal_bytes(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0, |value, byte| value * 10 + u32::from(byte - b'0'))
}

fn is_break(character: char) -> bool {
    matches!(character, '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

fn yaml_printable(character: char) -> bool {
    character == '\n'
        || ('\u{20}'..='\u{7e}').contains(&character)
        || ('\u{a0}'..='\u{d7ff}').contains(&character)
        || ('\u{e000}'..='\u{fffd}').contains(&character)
            && !matches!(character, '\u{feff}' | '\u{fffe}' | '\u{ffff}')
}

fn special_character(character: char) -> bool {
    character != '\t' && !yaml_printable(character)
}

fn single_quoted_allowed(value: &str) -> bool {
    let mut previous = None;
    for character in value.chars() {
        if character == '\t'
            || special_character(character)
            || previous == Some(' ') && is_break(character)
            || is_break(previous.unwrap_or('\0')) && character == ' '
        {
            return false;
        }
        previous = Some(character);
    }
    true
}

fn block_allowed(value: &str) -> bool {
    if value.ends_with(' ') {
        return false;
    }
    let mut previous = None;
    for character in value.chars() {
        if special_character(character) || previous == Some(' ') && is_break(character) {
            return false;
        }
        previous = Some(character);
    }
    true
}

fn literal_scalar(value: &str) -> String {
    let mut out = String::from("|");
    if value
        .chars()
        .next()
        .is_some_and(|character| character == ' ' || is_break(character))
    {
        out.push('2');
    }
    if !value.chars().last().is_some_and(is_break) {
        out.push('-');
    } else if value.chars().rev().nth(1).is_some_and(is_break) {
        out.push('+');
    }
    out.push('\n');
    let mut after_break = true;
    for character in value.chars() {
        if is_break(character) {
            out.push(character);
            after_break = true;
        } else {
            if after_break {
                out.push_str("  ");
                after_break = false;
            }
            out.push(character);
        }
    }
    out
}

fn single_quoted(value: &str) -> String {
    let mut out = String::from("'");
    let mut after_break = false;
    for character in value.chars() {
        if is_break(character) {
            out.push(character);
            after_break = true;
            continue;
        }
        if after_break {
            out.push_str("  ");
            after_break = false;
        }
        if character == '\'' {
            out.push('\'');
        }
        out.push(character);
    }
    out.push('\'');
    out
}

fn double_quoted(value: &str) -> String {
    let mut out = String::from("\"");
    for character in value.chars() {
        match character {
            '\0' => out.push_str("\\0"),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{b}' => out.push_str("\\v"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '\u{1b}' => out.push_str("\\e"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{85}' => out.push_str("\\N"),
            '\u{2028}' => out.push_str("\\L"),
            '\u{2029}' => out.push_str("\\P"),
            character if !yaml_printable(character) => {
                let code = character as u32;
                if code <= 0xff {
                    out.push_str(&format!("\\x{code:02X}"));
                } else if code <= 0xffff {
                    out.push_str(&format!("\\u{code:04X}"));
                } else {
                    out.push_str(&format!("\\U{code:08X}"));
                }
            }
            character => out.push(character),
        }
    }
    out.push('"');
    out
}

fn plain_yaml_safe(value: &str) -> bool {
    if value.is_empty()
        || value.starts_with([' ', '\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'])
        || value.ends_with([' ', '\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'])
        || value.starts_with("---")
        || value.starts_with("...")
        || !single_quoted_allowed(value)
        || value.chars().any(is_break)
    {
        return false;
    }
    let mut characters = value.chars();
    let first = characters.next().unwrap_or_default();
    if matches!(
        first,
        '#' | '['
            | ']'
            | '{'
            | '}'
            | ','
            | '&'
            | '*'
            | '!'
            | '|'
            | '>'
            | '\''
            | '"'
            | '%'
            | '@'
            | '`'
    ) || (matches!(first, '-' | '?' | ':')
        && characters
            .next()
            .is_none_or(|next| next == ' ' || next == '\t'))
    {
        return false;
    }
    let mut characters = value.chars().peekable();
    let mut previous = None;
    while let Some(character) = characters.next() {
        if character == ':'
            && characters
                .peek()
                .is_none_or(|next| *next == ' ' || *next == '\t')
        {
            return false;
        }
        if character == '#' && previous.is_some_and(|next| next == ' ' || next == '\t') {
            return false;
        }
        previous = Some(character);
    }
    true
}

pub fn previous_release_routing_type(actual: FactType, scope: FactScope) -> FactType {
    match scope {
        FactScope::Global if matches!(actual, FactType::User | FactType::Feedback) => actual,
        FactScope::Global => FactType::User,
        FactScope::Project if matches!(actual, FactType::Project | FactType::Reference) => actual,
        FactScope::Project => FactType::Project,
    }
}

pub fn render_index_line(name: &str, memory: &Memory) -> String {
    let title = if !one_line(&memory.title).is_empty() {
        one_line(&memory.title)
    } else {
        name.replace('-', " ")
    };
    let marker = if resolve_activation(memory) == Activation::Pinned {
        " pinned"
    } else {
        ""
    };
    format!(
        "- [{}]({name}.md) — [{}/{}{marker}] {}",
        title,
        memory.resolved_scope().as_str(),
        memory.fact_type.as_str(),
        one_line(&memory.description),
    )
}
