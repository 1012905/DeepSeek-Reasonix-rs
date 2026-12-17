//! Word boundaries: UAX #29, plus the two tailorings terminal text needs.
//!
//! Bare UAX #29 breaks `--flag` and `foo-bar` apart (hyphen is
//! `Word_Break=Other`) and breaks between every ideograph, so both are glued
//! back: a hyphen joins the word it touches, and CJK selects the run of one
//! script. Everything else is the standard rule set, which keeps `example.com`,
//! `1,000` and `v1.2.3` whole.

use std::ops::Range;

use tui_core::{TextRow, floor_boundary};
use unicode_segmentation::UnicodeSegmentation;

/// Script id for the four CJK families that are written without spaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    Han,
    Hiragana,
    Katakana,
    Hangul,
}

const SCRIPT_RANGES: &[(u32, u32, Script)] = &[
    (0x1100, 0x11ff, Script::Hangul),
    (0x3130, 0x318f, Script::Hangul),
    (0x3400, 0x4dbf, Script::Han),
    (0x4e00, 0x9fff, Script::Han),
    (0xf900, 0xfaff, Script::Han),
    (0x20000, 0x2ebef, Script::Han),
    (0x3040, 0x309f, Script::Hiragana),
    (0x30a0, 0x30ff, Script::Katakana),
    (0x31f0, 0x31ff, Script::Katakana),
    (0xac00, 0xd7af, Script::Hangul),
];

fn script(ch: char) -> Option<Script> {
    let code = ch as u32;
    SCRIPT_RANGES
        .iter()
        .find(|(start, end, _)| (*start..=*end).contains(&code))
        .map(|(_, _, script)| *script)
}

/// Word span around `offset`, starting the scan at the row the click landed in
/// so a large region costs one row, not the whole block. A word cut by that row
/// edge (a wrapped URL or identifier) is rescanned from the start.
pub(crate) fn bounds(text: &str, rows: &[TextRow], offset: usize) -> Range<usize> {
    let from = rows
        .iter()
        .find(|row| row.range.start <= offset && offset < row.range.end)
        .or_else(|| {
            rows.iter()
                .find(|row| row.range.start <= offset && offset <= row.range.end)
        })
        .map_or(0, |row| row.range.start);
    let span = bounds_from(text, from, offset);
    if from == 0 || span.start > from || !splits_token(text, from) {
        return span;
    }
    bounds_from(text, 0, offset)
}

fn bounds_from(text: &str, from: usize, offset: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let offset = floor_boundary(text, offset);
    // A click on a trailing empty row reports the end of the text; back up to
    // the last character so there is a segment to select.
    let from = floor_boundary(text, from.min(offset));
    let from = if from < text.len() {
        from
    } else {
        text[..from]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index)
    };
    let segments: Vec<Range<usize>> = text[from..]
        .split_word_bound_indices()
        .map(|(start, segment)| from + start..from + start + segment.len())
        .collect();
    let index = segments
        .iter()
        .position(|segment| segment.start <= offset && offset < segment.end)
        .or_else(|| segments.iter().position(|segment| segment.end == offset))
        // The segments tile the slice, so a miss only happens past the end.
        .unwrap_or(segments.len() - 1);
    let mut lo = index;
    let mut hi = index;
    while lo > 0 && joins(text, &segments[lo - 1], &segments[lo]) {
        lo -= 1;
    }
    while hi + 1 < segments.len() && joins(text, &segments[hi], &segments[hi + 1]) {
        hi += 1;
    }
    segments[lo].start..segments[hi].end
}

/// Whether a soft wrap at `at` landed inside one token, which only happens for
/// text with no break opportunity (long URLs, identifiers, unspaced CJK).
fn splits_token(text: &str, at: usize) -> bool {
    let (Some(left), Some(right)) = (text[..at].chars().next_back(), text[at..].chars().next())
    else {
        return false;
    };
    match (script(left), script(right)) {
        (Some(left), Some(right)) => left == right,
        _ => token(left) && token(right),
    }
}

fn token(ch: char) -> bool {
    script(ch).is_none() && (ch.is_alphanumeric() || matches!(ch, '_' | '-' | '\''))
}

fn joins(text: &str, left: &Range<usize>, right: &Range<usize>) -> bool {
    let (Some(left), Some(right)) = (
        text[left.clone()].chars().next_back(),
        text[right.clone()].chars().next(),
    ) else {
        return false;
    };
    glue(left, right)
}

fn glue(left: char, right: char) -> bool {
    if let (Some(left), Some(right)) = (script(left), script(right)) {
        return left == right;
    }
    let hyphen = |ch: char| ch == '-';
    (hyphen(left) && token(right))
        || (token(left) && hyphen(right))
        || (hyphen(left) && hyphen(right))
}

#[cfg(test)]
mod tests {
    use tui_core::TextBreak;

    use super::*;

    fn span(text: &str, offset: usize) -> &str {
        let range = bounds_from(text, 0, offset);
        &text[range]
    }

    fn row(range: Range<usize>) -> TextRow {
        TextRow {
            x: 0,
            y: 0,
            width: 0,
            range,
            break_after: TextBreak::Soft,
            ellipsis: false,
        }
    }

    #[test]
    fn uax29_keeps_domains_numbers_and_versions() {
        for (text, offset, expected) in [
            ("example.com", 2, "example.com"),
            ("example.com", 8, "example.com"),
            ("127.0.0.1:8080", 0, "127.0.0.1"),
            ("main.rs", 1, "main.rs"),
            ("1,000", 0, "1,000"),
            ("v1.2.3", 3, "v1.2.3"),
            ("don't", 2, "don't"),
            ("snake_case", 6, "snake_case"),
            ("hello world", 7, "world"),
        ] {
            assert_eq!(span(text, offset), expected, "{text:?} at {offset}");
        }
    }

    #[test]
    fn hyphens_join_the_word_they_touch() {
        for (text, offset, expected) in [
            ("--verbose", 0, "--verbose"),
            ("--verbose", 4, "--verbose"),
            ("foo-bar", 5, "foo-bar"),
            ("-1", 0, "-1"),
            ("----------", 3, "----------"),
            ("a - b", 2, "-"),
        ] {
            assert_eq!(span(text, offset), expected, "{text:?} at {offset}");
        }
    }

    #[test]
    fn cjk_selects_one_script_run() {
        for (text, offset, expected) in [
            ("你好世界", 1, "你好世界"),
            ("你好，世界", 1, "你好"),
            ("ひらがな", 2, "ひらがな"),
            ("サーバー", 0, "サーバー"),
            ("한국어", 0, "한국어"),
            ("foo 你好bar", 4, "你好"),
            ("服务器-01", 0, "服务器"),
        ] {
            assert_eq!(span(text, offset), expected, "{text:?} at {offset}");
        }
    }

    #[test]
    fn emoji_clusters_stay_whole() {
        assert_eq!(span("👍👍", 0), "👍");
        assert_eq!(span("🙋🏽‍♂️", 0), "🙋🏽‍♂️");
    }

    #[test]
    fn the_end_of_text_selects_the_last_segment() {
        assert_eq!(span("hello", 5), "hello");
        assert_eq!(span("a-", 2), "a-");
        assert_eq!(span("", 0), "");
    }

    #[test]
    fn the_window_trims_the_span_but_not_the_scan() {
        let text = "hello world";
        let rows = [row(0..6), row(6..11)];
        assert_eq!(bounds(text, &rows, 8), 6..11);
        // A window opening mid-word can only report what it can see; the
        // caller clamps to the painted row either way.
        assert_eq!(bounds_from("abcdef", 3, 4), 3..6);
    }

    #[test]
    fn a_click_on_a_trailing_empty_row_selects_the_last_break() {
        let text = "hello
";
        let rows = [row(0..6), row(6..6)];
        assert_eq!(bounds(text, &rows, 6), 5..6);
    }

    #[test]
    fn a_token_split_by_the_row_edge_is_scanned_from_the_start() {
        let text = "prefix a_very_long_identifier_that_wraps suffix";
        let split = text.find("that").unwrap();
        let rows = [row(0..split), row(split..text.len())];
        assert_eq!(
            &text[bounds(text, &rows, split + 1)],
            "a_very_long_identifier_that_wraps"
        );
    }
}
