//! 文本坐标原语：规范化、字形边界与词/行边界

use tui_render::floor_boundary;
use unicode_segmentation::UnicodeSegmentation;

use super::LineMode;

/// Tab 展开成几个空格
const TAB_WIDTH: usize = 4;

/// 规范化为可渲染文本：统一换行、Tab 展开、丢弃控制符；单行把换行折成空格
pub(super) fn normalize_text(raw: &str, lines: LineMode) -> String {
    let raw = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\n' if lines == LineMode::Multi => out.push('\n'),
            '\n' => out.push(' '),
            '\t' => out.extend(std::iter::repeat_n(' ', TAB_WIDTH)),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    out
}

/// 原子标签规范化：换行一律折成空格，Tab 展开、控制符丢弃
pub(super) fn normalize_atom_text(raw: &str) -> String {
    normalize_text(&raw.replace(['\r', '\n'], " "), LineMode::Multi)
}

pub(super) fn truncate_bytes(text: &str, limit: usize) -> String {
    text[..floor_boundary(text, limit)].to_owned()
}

pub(super) fn grapheme_before(text: &str, offset: usize) -> Option<usize> {
    let end = offset.min(text.len());
    text[..end]
        .grapheme_indices(true)
        .next_back()
        .map(|(index, _)| index)
}

pub(super) fn grapheme_after(text: &str, offset: usize) -> Option<usize> {
    let start = offset.min(text.len());
    text[start..]
        .grapheme_indices(true)
        .next()
        .map(|(index, grapheme)| start + index + grapheme.len())
}

/// 吸附到字形边界；恰好落在边界时保留偏移，越界收到末尾
pub(super) fn snap(text: &str, offset: usize) -> usize {
    if offset >= text.len() {
        return text.len();
    }
    grapheme_start(text, offset)
}

/// 落在字形内部才回退；恰好落在字形边界时保留 offset，否则点击/补全会左移一格
fn grapheme_start(text: &str, offset: usize) -> usize {
    if offset >= text.len() {
        return text.len();
    }
    match text[..offset].grapheme_indices(true).next_back() {
        Some((start, grapheme)) if start + grapheme.len() == offset => offset,
        Some((start, _)) => start,
        None => offset,
    }
}

pub(super) fn line_start(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0)
}

pub(super) fn line_end(text: &str, offset: usize) -> usize {
    let start = offset.min(text.len());
    text[start..]
        .find('\n')
        .map(|index| start + index)
        .unwrap_or(text.len())
}

/// 一行内第 `column` 列对应的字节偏移；宽字符跨列时停在它前面
pub(super) fn offset_at_column(text: &str, start: usize, column: u16) -> usize {
    let end = line_end(text, start);
    let mut used = 0u16;
    let mut offset = start;
    for (index, ch) in text[start..end].char_indices() {
        let next = used.saturating_add(crate::text::char_width(ch));
        if next > column {
            break;
        }
        used = next;
        offset = start + index + ch.len_utf8();
    }
    offset
}

pub(super) fn word_start(text: &str, offset: usize) -> usize {
    let mut cursor = offset.min(text.len());
    while let Some(start) = grapheme_before(text, cursor) {
        let grapheme = &text[start..cursor];
        if grapheme.chars().all(char::is_whitespace) {
            cursor = start;
        } else {
            break;
        }
    }
    while let Some(start) = grapheme_before(text, cursor) {
        let grapheme = &text[start..cursor];
        if grapheme.chars().all(char::is_whitespace) {
            break;
        }
        cursor = start;
    }
    cursor
}

pub(super) fn word_end(text: &str, offset: usize) -> usize {
    let mut cursor = offset.min(text.len());
    while let Some(end) = grapheme_after(text, cursor) {
        let grapheme = &text[cursor..end];
        if grapheme.chars().all(char::is_whitespace) {
            break;
        }
        cursor = end;
    }
    while let Some(end) = grapheme_after(text, cursor) {
        let grapheme = &text[cursor..end];
        if !grapheme.chars().all(char::is_whitespace) {
            break;
        }
        cursor = end;
    }
    cursor
}
