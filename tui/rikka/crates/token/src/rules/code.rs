use crate::cost::Cost;
use crate::rules::{dense, prose};
use crate::scan::{Segment, SegmentKind, scan};

pub(crate) fn looks_like(text: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "fn ",
        "let ",
        "pub ",
        "struct ",
        "enum ",
        "impl ",
        "trait ",
        "mod ",
        "use ",
        "def ",
        "class ",
        "import ",
        "from ",
        "return ",
        "const ",
        "var ",
        "function ",
        "if ",
        "for ",
        "while ",
        "match ",
        "switch ",
        "case ",
        "package ",
        "public ",
        "private ",
        "void ",
        "async ",
        "await ",
        "try ",
        "catch ",
        "throw ",
        "select ",
        "insert ",
        "update ",
        "delete ",
        "create ",
        "table ",
        "where ",
        "#include",
        "#define",
        "#if",
        "#endif",
        "#pragma",
    ];

    let mut score = 0;
    let mut indented = 0;
    let mut semicolons = 0;
    let mut braces = 0;
    let mut keywords = 0;
    let mut tag_lines = 0;
    let mut call_lines = 0;
    let mut lines = 0;

    for line in text.lines().take(60) {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        lines += 1;
        if line.len() != trimmed.len() {
            indented += 1;
        }
        if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
            score += 1;
        }
        if trimmed.ends_with(';') || trimmed.ends_with('{') || trimmed.ends_with('}') {
            score += 1;
        }
        if trimmed.starts_with("<") && trimmed.ends_with('>') {
            tag_lines += 1;
            score += 1;
        }
        if is_call_line(trimmed) {
            call_lines += 1;
            score += 1;
        }
        semicolons += trimmed.matches(';').count();
        braces += trimmed.chars().filter(|ch| matches!(ch, '{' | '}')).count();
        if KEYWORDS.iter().any(|keyword| trimmed.starts_with(keyword)) {
            keywords += 1;
            score += 1;
        }
        if trimmed.contains(" = ")
            || trimmed.contains("=>")
            || trimmed.contains("::")
            || trimmed.contains("->")
        {
            score += 1;
        }
    }

    if lines == 0 {
        return false;
    }
    let chars = text.chars().count().max(1);
    let dense = text
        .chars()
        .filter(|ch| {
            matches!(
                ch,
                ';' | '{' | '}' | '(' | ')' | '[' | ']' | '=' | '<' | '>'
            )
        })
        .count()
        * 100
        / chars;

    tag_lines >= 2
        || call_lines >= 2
        || score >= 3 && (semicolons >= 1 || braces >= 2 || indented >= 2)
        || score >= 2 && indented >= 2
        || keywords >= 1 && braces >= 1 && dense >= 8
        || keywords >= 1 && indented >= 1
        || keywords >= 1 && semicolons >= 1 && dense >= 10
        || braces >= 2 && dense >= 12
}

fn is_call_line(text: &str) -> bool {
    let Some(open) = text.find('(') else {
        return false;
    };
    if open == 0 || !text.ends_with(')') {
        return false;
    }
    text[..open]
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':' | '!'))
}

pub(crate) fn estimate(text: &str) -> u64 {
    let mut cost = Cost::default();
    let mut in_block_comment = false;

    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').unwrap_or(body);
        cost.add(scan_line(body, &mut in_block_comment));
        if line.ends_with('\n') {
            cost.add(1000);
        }
    }

    cost.finish(text.is_empty())
}

fn scan_line(line: &str, in_block_comment: &mut bool) -> u64 {
    let mut cost = 0u64;
    let mut rest = line;
    let mut at_start = true;

    if *in_block_comment {
        if let Some(end) = rest.find("*/") {
            cost = cost.saturating_add(prose::estimate(&rest[..end]).saturating_mul(1000));
            cost = cost.saturating_add(2000);
            rest = &rest[end + 2..];
            *in_block_comment = false;
        } else {
            return prose::estimate(rest).saturating_mul(1000);
        }
    }

    while !rest.is_empty() {
        if rest.chars().next().is_some_and(char::is_whitespace) {
            let end = rest
                .find(|ch: char| !ch.is_whitespace())
                .unwrap_or(rest.len());
            let segment = Segment {
                kind: SegmentKind::Whitespace,
                text: &rest[..end],
                at_line_start: at_start,
            };
            cost = cost.saturating_add(prose::whitespace_cost(&segment));
            rest = &rest[end..];
            at_start = false;
            continue;
        }

        if rest.starts_with("//") {
            if is_scheme_separator(line, rest) {
                cost = cost.saturating_add(prose::punct_cost_with("//", 800));
                rest = &rest[2..];
                at_start = false;
                continue;
            }
            cost = cost
                .saturating_add(2000)
                .saturating_add(prose::estimate(&rest[2..]).saturating_mul(1000));
            break;
        }

        if rest.starts_with("/*") {
            if let Some(end) = rest[2..].find("*/") {
                cost = cost
                    .saturating_add(2000)
                    .saturating_add(prose::estimate(&rest[2..2 + end]).saturating_mul(1000));
                rest = &rest[end + 4..];
                at_start = false;
            } else {
                cost = cost
                    .saturating_add(2000)
                    .saturating_add(prose::estimate(&rest[2..]).saturating_mul(1000));
                *in_block_comment = true;
                break;
            }
            continue;
        }

        if rest.starts_with('#') && is_hash_comment(rest) {
            cost = cost
                .saturating_add(1000)
                .saturating_add(prose::estimate(&rest[1..]).saturating_mul(1000));
            break;
        }

        if let Some(quote) = quote_start(rest) {
            let (end, closed) = string_end(rest, quote);
            let content_end = if closed { end - quote.len_utf8() } else { end };
            cost = cost
                .saturating_add(2000)
                .saturating_add(prose::estimate(&rest[1..content_end]).saturating_mul(1000));
            rest = &rest[end..];
            at_start = false;
            continue;
        }

        let end = next_special(rest);
        let fragment = &rest[..end];
        cost = cost.saturating_add(fragment_cost(fragment, at_start));
        rest = &rest[end..];
        at_start = false;
    }

    cost
}

fn fragment_cost(fragment: &str, at_line_start: bool) -> u64 {
    let mut cost = Cost::default();
    scan(fragment, |segment| {
        let segment = Segment {
            at_line_start: at_line_start && segment.at_line_start,
            ..segment
        };
        cost.add(match segment.kind {
            SegmentKind::Word => prose::word_cost(segment.text),
            SegmentKind::Number => prose::number_cost(segment.text),
            SegmentKind::Whitespace => prose::whitespace_cost(&segment),
            SegmentKind::Punct => prose::punct_cost_with(segment.text, 800),
            SegmentKind::Cjk => prose::cjk_cost(segment.text),
            SegmentKind::Emoji => prose::emoji_cost(segment.text),
            SegmentKind::Dense => dense::cost(segment.text),
            SegmentKind::Other => prose::other_cost(segment.text),
        });
    });
    cost.milli()
}

fn is_scheme_separator(line: &str, rest: &str) -> bool {
    let offset = line.len() - rest.len();
    line[..offset].ends_with(':')
}

fn is_hash_comment(rest: &str) -> bool {
    let Some(after) = rest.strip_prefix('#') else {
        return false;
    };
    if after.starts_with('[') || after.starts_with("![") {
        return false;
    }
    const PREPROCESSOR: &[&str] = &[
        "include", "define", "if", "ifdef", "ifndef", "endif", "pragma", "import",
    ];
    !PREPROCESSOR
        .iter()
        .any(|keyword| after.starts_with(keyword))
}

fn quote_start(rest: &str) -> Option<char> {
    let quote = rest.chars().next()?;
    match quote {
        '"' | '`' => Some(quote),
        '\'' => {
            let mut count = 0;
            let mut chars = rest[1..].char_indices();
            while let Some((_, ch)) = chars.next() {
                count += 1;
                if ch == '\\' {
                    chars.next();
                    continue;
                }
                if ch == '\'' {
                    return Some(quote);
                }
                if count > 8 {
                    break;
                }
            }
            None
        }
        _ => None,
    }
}

fn string_end(rest: &str, quote: char) -> (usize, bool) {
    let mut chars = rest[quote.len_utf8()..].char_indices();
    while let Some((index, ch)) = chars.next() {
        if ch == '\\' {
            chars.next();
            continue;
        }
        if ch == quote {
            return (quote.len_utf8() + index + ch.len_utf8(), true);
        }
    }
    (rest.len(), false)
}

fn next_special(rest: &str) -> usize {
    let mut index = 0;
    while index < rest.len() {
        let tail = &rest[index..];
        let ch = tail.chars().next().expect("non-empty tail");
        if ch.is_whitespace()
            || tail.starts_with("//")
            || tail.starts_with("/*")
            || quote_start(tail).is_some()
            || ch == '#' && is_hash_comment(tail)
        {
            break;
        }
        index += ch.len_utf8();
    }
    index.max(rest.chars().next().map(char::len_utf8).unwrap_or(0))
}
