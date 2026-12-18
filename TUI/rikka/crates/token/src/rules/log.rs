use crate::cost::Cost;
use crate::rules::{code, prose};

pub(crate) fn looks_like(text: &str) -> bool {
    let mut timestamped = 0;
    let mut leveled = 0;
    let mut key_values = 0;

    for line in text.lines().take(40) {
        let mut rest = line;
        if let Some(length) = timestamp_len(rest) {
            timestamped += 1;
            rest = &rest[length..];
        }
        if level_prefix(rest).is_some() {
            leveled += 1;
        }
        let pairs = line
            .split_whitespace()
            .filter(|word| {
                word.contains('=')
                    && !word.starts_with('=')
                    && !word.ends_with('=')
                    && word.len() > 1
            })
            .count();
        if pairs >= 2 {
            key_values += 1;
        }
    }

    (timestamped >= 2 && leveled >= 1)
        || (leveled >= 2 && key_values >= 1)
        || (timestamped >= 2 && key_values >= 1)
}

pub(crate) fn estimate(text: &str) -> u64 {
    let mut cost = Cost::default();
    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').unwrap_or(body);
        let mut rest = body;

        if let Some(length) = timestamp_len(rest) {
            cost.add(timestamp_cost(&rest[..length]));
            rest = &rest[length..];
        }
        if let Some((level, after)) = level_prefix(rest) {
            cost.add(level);
            rest = after;
        }
        cost.add(if is_stack_line(rest) {
            code::estimate(rest).saturating_mul(1000)
        } else {
            prose::estimate(rest).saturating_mul(1000)
        });
        if line.ends_with('\n') {
            cost.add(1000);
        }
    }
    cost.finish(text.is_empty())
}

fn timestamp_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let (start, bracketed) = if bytes.first() == Some(&b'[') {
        (1, true)
    } else {
        (0, false)
    };
    let rest = &text[start..];
    let length = if is_date(rest) {
        let bytes = rest.as_bytes();
        let mut length = 10;
        if bytes.len() >= 19
            && matches!(bytes[10], b'T' | b' ')
            && rest.get(11..19).is_some_and(is_time)
        {
            length = 19;
            if bytes.get(length) == Some(&b'.') {
                length += 1;
                while bytes.get(length).is_some_and(u8::is_ascii_digit) {
                    length += 1;
                }
            }
            if bytes.get(length) == Some(&b'Z') {
                length += 1;
            } else if matches!(bytes.get(length), Some(b'+' | b'-'))
                && bytes.len() >= length + 6
                && bytes[length + 3] == b':'
            {
                length += 6;
            }
        }
        length
    } else if is_time(rest) {
        8
    } else if is_epoch(rest) {
        rest.bytes().take_while(u8::is_ascii_digit).count()
    } else {
        return None;
    };

    if bracketed {
        if rest.as_bytes().get(length) == Some(&b']') {
            Some(start + length + 1)
        } else {
            None
        }
    } else {
        Some(length)
    }
}

fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 10
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && matches!(bytes[4], b'-' | b'/')
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == bytes[4]
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

fn is_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 8
        && bytes[..2].iter().all(u8::is_ascii_digit)
        && bytes[2] == b':'
        && bytes[3..5].iter().all(u8::is_ascii_digit)
        && bytes[5] == b':'
        && bytes[6..8].iter().all(u8::is_ascii_digit)
}

fn is_epoch(text: &str) -> bool {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if !matches!(digits, 10 | 13) {
        return false;
    }
    text.as_bytes()
        .get(digits)
        .is_none_or(u8::is_ascii_whitespace)
}

fn timestamp_cost(text: &str) -> u64 {
    let mut cost = if text.contains(':') {
        if text.contains('T') || text.contains(' ') {
            12_000
        } else {
            4_000
        }
    } else if is_date(text.trim_matches('[').trim_matches(']')) {
        8_000
    } else {
        3_000
    };
    if text.starts_with('[') {
        cost += 1000;
    }
    cost
}

fn is_stack_line(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("at ")
        || trimmed.starts_with("File \"")
        || trimmed.starts_with("Caused by:")
        || trimmed.starts_with("Traceback")
        || trimmed.starts_with("... ")
        || trimmed.starts_with("thread '")
        || trimmed.starts_with("goroutine ")
}

fn level_prefix(text: &str) -> Option<(u64, &str)> {
    let trimmed = text.trim_start();
    const LEVELS: &[&str] = &[
        "CRITICAL", "WARNING", "TRACE", "DEBUG", "ERROR", "FATAL", "INFO", "WARN", "ERR",
    ];
    for level in LEVELS {
        if let Some(after) = trimmed.strip_prefix(level)
            && (after.is_empty()
                || after.starts_with(char::is_whitespace)
                || after.starts_with('[')
                || after.starts_with(':'))
        {
            return Some((1000, after));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{estimate, is_stack_line, level_prefix, timestamp_len};

    #[test]
    fn recognizes_common_log_prefixes() {
        assert_eq!(
            timestamp_len("2026-12-10T19:59:31.284Z INFO ready"),
            Some(24)
        );
        assert_eq!(timestamp_len("[2026-12-10 19:59:31] WARN slow"), Some(21));
        assert_eq!(timestamp_len("19:59:31 DEBUG tick"), Some(8));
        assert_eq!(level_prefix(" INFO ready"), Some((1000, " ready")));
        assert!(is_stack_line("    at app::main (src/main.rs:1:2)"));
        assert!(is_stack_line("File \"app.py\", line 3, in <module>"));
    }

    #[test]
    fn plain_text_stays_prose_sized() {
        assert_eq!(estimate("abc def"), 2);
    }
}
