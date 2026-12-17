//! 显示宽度与截断
//!
//! 终端列坐标一律按显示宽度算，不按字节：中文字符占两列，混进来就会错位

use std::ops::Range;

use tui_render::TextSpan;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const ELLIPSIS: &str = "…";

/// 终端显示宽度；超出 `u16` 的极端文本按满格算
pub fn width(text: &str) -> u16 {
    u16::try_from(UnicodeWidthStr::width(text)).unwrap_or(u16::MAX)
}

/// 截到 `max` 列，超出时以省略号收尾
pub fn truncate(text: &str, max: u16) -> String {
    if max == 0 {
        return String::new();
    }
    if width(text) <= max {
        return text.to_owned();
    }
    let budget = max.saturating_sub(width(ELLIPSIS));
    format!("{}{ELLIPSIS}", head(text, budget))
}

/// 头部不超过 `max` 列的一段，不切断字符
pub fn head(text: &str, max: u16) -> &str {
    let mut used = 0u16;
    for (index, ch) in text.char_indices() {
        let next = used.saturating_add(char_width(ch));
        if next > max {
            return &text[..index];
        }
        used = next;
    }
    text
}

/// 尾部不超过 `max` 列的一段，不切断字符；单行输入靠它把光标留在可视区
pub fn tail(text: &str, max: u16) -> &str {
    let mut used = 0u16;
    for (index, ch) in text.char_indices().rev() {
        let next = used.saturating_add(char_width(ch));
        if next > max {
            return &text[index + ch.len_utf8()..];
        }
        used = next;
    }
    text
}

pub fn char_width(ch: char) -> u16 {
    u16::try_from(UnicodeWidthChar::width(ch).unwrap_or(0)).unwrap_or(u16::MAX)
}

/// 按显示宽度硬换行，给出每一段的字节区间
///
/// 与 [`head`] 同一条断法：先按换行符切行（空行给空区间），超宽的行逐段切到
/// `max` 列；宽过一列的字符单独成段，宁可溢出一列也不空转
pub fn wrap_ranges(text: &str, max: u16) -> Vec<Range<usize>> {
    let max = max.max(1);
    let mut out = Vec::new();
    let mut offset = 0usize;
    for line in text.split('\n') {
        if line.is_empty() {
            out.push(offset..offset);
        } else {
            let mut start = offset;
            let mut rest = line;
            while !rest.is_empty() {
                let head = head(rest, max);
                let take = if head.is_empty() {
                    rest.chars().next().map_or(1, char::len_utf8)
                } else {
                    head.len()
                };
                out.push(start..start + take);
                start += take;
                rest = &rest[take..];
            }
        }
        offset += line.len() + 1;
    }
    out
}

/// 按显示宽度把一串 span 切成屏幕行：每行是若干 span，宽度不超过 `max`
///
/// 传进来的 span 必须首尾相接（[`crate::highlight::spans`] 的产物即是），坐标按
/// 规范化后的文本算：tab 已展开、控制字符已丢弃
pub fn wrap_spans(spans: &[TextSpan], max: u16) -> Vec<Vec<TextSpan>> {
    let text: String = spans.iter().map(|span| span.text.as_str()).collect();
    let mut out = Vec::new();
    let mut index = 0usize;
    let mut start = 0usize;
    for range in wrap_ranges(&text, max) {
        let mut row = Vec::new();
        while index < spans.len() {
            let span = &spans[index];
            let end = start.saturating_add(span.text.len());
            if end <= range.start {
                start = end;
                index += 1;
                continue;
            }
            if start >= range.end {
                break;
            }
            let from = range.start.max(start) - start;
            let to = range.end.min(end) - start;
            if let Some(slice) = span.text.get(from..to)
                && !slice.is_empty()
            {
                row.push(TextSpan::new(slice, span.style));
            }
            if end > range.end {
                break;
            }
            start = end;
            index += 1;
        }
        out.push(row);
    }
    out
}

/// `needle` 已小写：先按原样找，找不到再小写一次
/// 中文与小写文本不分配；只有真的需要折叠大小写时才复制
pub fn contains_lower(haystack: &str, needle: &str) -> bool {
    needle.is_empty() || haystack.contains(needle) || haystack.to_lowercase().contains(needle)
}

/// epoch 毫秒加时区偏移 → 本地 `HH:MM`；跨日按 24 小时取模
pub fn clock(ms: u64, offset_seconds: i32) -> String {
    let seconds = i64::try_from(ms / 1_000).unwrap_or(i64::MAX) + i64::from(offset_seconds);
    let minutes = seconds.div_euclid(60).rem_euclid(24 * 60);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_render::{Color, Style};

    #[test]
    fn wrap_ranges_cut_lines_by_columns_and_keep_empty_ones() {
        assert_eq!(wrap_ranges("abcdef\n\nab", 3), [0..3, 3..6, 7..7, 8..10]);
        // 宽过一列的字符单独成段，不空转
        assert_eq!(wrap_ranges("重命名", 1), [0..3, 3..6, 6..9]);
    }

    #[test]
    fn wrap_spans_keep_each_style_on_its_own_row() {
        let red = Style::new().fg(Color::Red);
        let blue = Style::new().fg(Color::Blue);
        let spans = [TextSpan::new("aa", red), TextSpan::new("bbbb", blue)];
        let rows = wrap_spans(&spans, 2);
        let texts: Vec<String> = rows
            .iter()
            .map(|row| row.iter().map(|span| span.text.as_str()).collect())
            .collect();
        assert_eq!(texts, ["aa", "bb", "bb"]);
        assert_eq!(rows[0][0].style.fg, Some(Color::Red));
        assert_eq!(rows[1][0].style.fg, Some(Color::Blue));
    }

    #[test]
    fn width_counts_columns_not_bytes() {
        assert_eq!(width("abc"), 3);
        assert_eq!(width("重命名会话"), 10);
        assert_eq!(width("abc重"), 5);
    }

    #[test]
    fn truncate_keeps_the_budget_in_columns() {
        assert_eq!(truncate("重命名会话", 10), "重命名会话");
        assert_eq!(truncate("重命名会话", 9), "重命名会…");
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("abc", 0), "");
    }

    #[test]
    fn contains_lower_folds_case_only_when_needed() {
        assert!(contains_lower("Main.rs", "main"));
        assert!(contains_lower("README", "read"));
        assert!(!contains_lower("Main.rs", "xyz"));
        assert!(contains_lower("任意", ""));
    }

    #[test]
    fn clock_shifts_into_the_local_day() {
        // 2026-11-13T10:58:00Z
        let ms = 1_794_567_480_000;
        assert_eq!(clock(ms, 0), "10:58");
        assert_eq!(clock(ms, 8 * 3600), "18:58");
        assert_eq!(clock(ms, -11 * 3600), "23:58");
        assert_eq!(clock(0, 8 * 3600), "08:00");
    }
}
