use crate::cost::Cost;
use crate::rules::dense;
use crate::scan::{
    Segment, SegmentKind, is_arabic_hebrew, is_armenian_georgian, is_cyrillic, is_dingbat,
    is_ethiopic, is_greek, is_indic, is_regional, is_skin_tone, is_southeast_asian, scan,
};

pub(crate) fn estimate(text: &str) -> u64 {
    let mut cost = Cost::default();
    let ascii = text.is_ascii();
    scan(text, |segment| {
        cost.add(match segment.kind {
            SegmentKind::Word => word_cost(segment.text),
            SegmentKind::Number => number_cost(segment.text),
            SegmentKind::Whitespace => {
                if ascii {
                    whitespace_cost_ascii(&segment)
                } else {
                    whitespace_cost(&segment)
                }
            }
            SegmentKind::Punct => punct_cost(segment.text),
            SegmentKind::Cjk => cjk_cost(segment.text),
            SegmentKind::Emoji => emoji_cost(segment.text),
            SegmentKind::Dense => dense::cost(segment.text),
            SegmentKind::Other => other_cost(segment.text),
        });
    });
    cost.finish(text.is_empty())
}

#[inline]
pub(crate) fn word_cost(run: &str) -> u64 {
    if let Some(cost) = long_run_cost(run) {
        return cost;
    }
    if run.is_ascii() {
        return ascii_word_cost(run);
    }

    let mut total = 0u64;
    let mut part_len = 0u64;
    let mut previous: Option<char> = None;
    let mut iter = run.chars().peekable();
    while let Some(ch) = iter.next() {
        if ch == '_' {
            total = total.saturating_add(word_part_cost(part_len));
            part_len = 0;
            previous = None;
            continue;
        }
        if let Some(prev) = previous {
            let next_is_lower = iter.peek().is_some_and(|next| next.is_lowercase());
            let boundary = ((prev.is_lowercase() || prev.is_numeric()) && ch.is_uppercase())
                || (prev.is_uppercase() && ch.is_uppercase() && next_is_lower)
                || (prev.is_numeric() && ch.is_alphabetic());
            if boundary {
                total = total.saturating_add(word_part_cost(part_len));
                part_len = 0;
            }
        }
        part_len += 1;
        previous = Some(ch);
    }
    total.saturating_add(word_part_cost(part_len))
}

#[inline]
fn ascii_word_cost(run: &str) -> u64 {
    let bytes = run.as_bytes();
    let mut total = 0u64;
    let mut part_len = 0u64;
    let mut previous: Option<u8> = None;
    for (index, byte) in bytes.iter().copied().enumerate() {
        if byte == b'_' {
            total = total.saturating_add(word_part_cost(part_len));
            part_len = 0;
            previous = None;
            continue;
        }
        if let Some(prev) = previous {
            let next_is_lower = bytes.get(index + 1).is_some_and(u8::is_ascii_lowercase);
            let boundary = ((prev.is_ascii_lowercase() || prev.is_ascii_digit())
                && byte.is_ascii_uppercase())
                || (prev.is_ascii_uppercase() && byte.is_ascii_uppercase() && next_is_lower)
                || (prev.is_ascii_digit() && byte.is_ascii_alphabetic());
            if boundary {
                total = total.saturating_add(word_part_cost(part_len));
                part_len = 0;
            }
        }
        part_len += 1;
        previous = Some(byte);
    }
    total.saturating_add(word_part_cost(part_len))
}

fn word_part_cost(length: u64) -> u64 {
    match length {
        0 => 0,
        1..=7 => 1000,
        8..=9 => 1500,
        10..=12 => 2000,
        13..=16 => 2500,
        _ => 2500u64.saturating_add((length - 16).div_ceil(4).saturating_mul(1000)),
    }
}

pub(crate) fn number_cost(run: &str) -> u64 {
    let digits = run.bytes().filter(u8::is_ascii_digit).count() as u64;
    match digits {
        0 => 1000,
        1..=3 => 1000,
        4..=6 => 2000,
        7..=9 => 3000,
        10..=12 => 4000,
        _ => 4000u64.saturating_add((digits - 12).div_ceil(3).saturating_mul(1000)),
    }
}

pub(crate) fn whitespace_cost(segment: &Segment<'_>) -> u64 {
    let text = segment.text;
    let newlines = text.chars().filter(|ch| *ch == '\n').count() as u64;
    let spaces = text.chars().map(space_width).sum::<u64>();
    whitespace_cost_parts(segment, newlines, spaces)
}

pub(crate) fn whitespace_cost_ascii(segment: &Segment<'_>) -> u64 {
    let bytes = segment.text.as_bytes();
    let newlines = bytes.iter().filter(|byte| **byte == b'\n').count() as u64;
    let spaces = bytes
        .iter()
        .map(|byte| match byte {
            b'\t' => 4,
            b'\n' | b'\r' => 0,
            _ => 1,
        })
        .sum::<u64>();
    whitespace_cost_parts(segment, newlines, spaces)
}

fn whitespace_cost_parts(segment: &Segment<'_>, newlines: u64, spaces: u64) -> u64 {
    let text = segment.text;
    if newlines > 0 {
        let tail = text.rsplit('\n').next().unwrap_or("");
        let tail_spaces = tail.chars().map(space_width).sum::<u64>();
        newlines
            .div_ceil(2)
            .saturating_mul(1000)
            .saturating_add(indent_cost(tail_spaces))
    } else if segment.at_line_start {
        indent_cost(spaces)
    } else {
        spaces.saturating_sub(1).div_ceil(4).saturating_mul(1000)
    }
}

/// 非换行空白占几格。tab 按 4 格，全角空格、NBSP 等其余空白按 1 格
fn space_width(ch: char) -> u64 {
    match ch {
        ' ' => 1,
        '\t' => 4,
        '\n' | '\r' => 0,
        _ => 1,
    }
}

fn indent_cost(spaces: u64) -> u64 {
    if spaces == 0 {
        0
    } else {
        spaces.div_ceil(4).saturating_mul(1000)
    }
}

pub(crate) fn punct_cost(run: &str) -> u64 {
    punct_cost_with(run, 500)
}

pub(crate) fn punct_cost_with(run: &str, per_char: u64) -> u64 {
    if let Some(cost) = long_run_cost(run) {
        return cost;
    }

    let mut count = 0u64;
    let mut offset = 0;
    while offset < run.len() {
        let rest = &run[offset..];
        if let Some(op) = MERGED.iter().find(|op| rest.starts_with(**op)) {
            count += 1;
            offset += op.len();
        } else {
            let ch = rest.chars().next().expect("non-empty rest");
            count += 1;
            offset += ch.len_utf8();
        }
    }
    (count.saturating_mul(per_char)).max(1000)
}

const MERGED: &[&str] = &[
    "...", "=>", "->", "<-", "==", "!=", "<=", ">=", "::", "&&", "||", "//", "/*", "*/", "()",
    "[]", "{}", "\"\"", "''",
];

pub(crate) fn cjk_cost(run: &str) -> u64 {
    run.chars()
        .map(|ch| match ch as u32 {
            0x3040..=0x30FF | 0x1B000..=0x1B16F => 1000,
            0xAC00..=0xD7AF
            | 0x1100..=0x11FF
            | 0x3130..=0x318F
            | 0xA960..=0xA97F
            | 0xD7B0..=0xD7FF => 850,
            0x3000..=0x303F | 0xFF00..=0xFFEF => 1000,
            _ => 750,
        })
        .fold(0u64, u64::saturating_add)
}

pub(crate) fn emoji_cost(run: &str) -> u64 {
    let mut total = 0u64;
    let mut iter = run.chars().peekable();
    while let Some(ch) = iter.next() {
        // 变体选择符与 ZWJ 属于前一个字符，开销由该簇的 base 覆盖
        if matches!(ch, '\u{200D}' | '\u{FE0E}' | '\u{FE0F}') {
            continue;
        }
        // 键帽修饰：与基字符（数字、`#`、`*` 各 1000）合计约 3000
        if ch == '\u{20E3}' {
            total = total.saturating_add(2000);
            continue;
        }
        if is_regional(ch) {
            if iter.peek().is_some_and(|next| is_regional(*next)) {
                iter.next();
                total = total.saturating_add(2000);
            } else {
                total = total.saturating_add(1000);
            }
            continue;
        }

        let mut base = if is_dingbat(ch) { 1000u64 } else { 2000 };
        loop {
            match iter.peek().copied() {
                Some('\u{FE0E}' | '\u{FE0F}') => {
                    iter.next();
                }
                Some(next) if is_skin_tone(next) => {
                    iter.next();
                    base = base.saturating_add(1000);
                }
                Some('\u{200D}') => {
                    iter.next();
                    if let Some(component) = iter.next() {
                        base = base.saturating_add(if is_dingbat(component) { 1000 } else { 2000 });
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        total = total.saturating_add(base);
    }
    total
}

pub(crate) fn other_cost(run: &str) -> u64 {
    if let Some(cost) = long_run_cost(run) {
        return cost;
    }

    run.chars()
        .map(|ch| {
            if ch.is_control() {
                1000
            } else if is_cyrillic(ch) {
                400
            } else if is_greek(ch) || is_arabic_hebrew(ch) || is_armenian_georgian(ch) {
                500
            } else if is_indic(ch) || is_southeast_asian(ch) {
                700
            } else if is_ethiopic(ch) {
                600
            } else {
                500
            }
        })
        .fold(0u64, u64::saturating_add)
}

/// 同字符长跑按 8 字符 1000 压缩，别让分隔线、填充符按字符逐个计费
fn long_run_cost(run: &str) -> Option<u64> {
    if run.len() <= 32 {
        return None;
    }
    let length = run.chars().count() as u64;
    if length > 32 && is_homogeneous(run) {
        Some(length.div_ceil(8).saturating_mul(1000))
    } else {
        None
    }
}

fn is_homogeneous(run: &str) -> bool {
    let mut chars = run.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    chars.all(|ch| ch == first)
}
