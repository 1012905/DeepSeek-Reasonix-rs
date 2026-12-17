//! Text spans, wrapping and the bounded measurement cache.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::Arc;

use lru::LruCache;
use unicode_linebreak::{BreakOpportunity, linebreaks};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::Style;

const CACHE_ENTRIES: usize = 2048;
/// Budget for cached rows, counted as text bytes plus row metadata: wrapping
/// one line into many rows must cost what the rows actually hold.
const CACHE_BYTES: usize = 16 << 20;
const TAB_WIDTH: usize = 4;
const ELLIPSIS: &str = "…";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WrapMode {
    Wrap,
    NoWrap,
    Truncate,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSpan {
    pub text: String,
    pub style: Style,
    hit: Option<Arc<str>>,
}

impl TextSpan {
    pub fn new(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
            hit: None,
        }
    }

    /// Makes every row this span paints hittable under `id`. The region is
    /// registered from the same measurement that places the text, so a wrapped
    /// line yields one region per row and the click target cannot drift.
    /// Hits take precedence over text selection.
    pub fn hit(mut self, id: impl Into<String>) -> Self {
        self.hit = Some(Arc::from(id.into()));
        self
    }
}

#[derive(Debug, Clone)]
pub(crate) struct StyledSpan {
    pub range: Range<usize>,
    pub style: Style,
    pub hit: Option<Arc<str>>,
}

#[derive(Debug, Clone)]
pub struct TextNode {
    pub(crate) text: Arc<str>,
    pub(crate) spans: Vec<StyledSpan>,
    pub(crate) wrap: WrapMode,
    pub(crate) align: Align,
    /// 悬挂缩进：首行之后的每一行从这一列起，可用宽度同步收窄
    pub(crate) hang: u16,
    /// 不拆分的区间：换行时整段留在同一行，选区碰到整段扩到整枚
    pub(crate) atoms: Vec<Range<usize>>,
    pub(crate) selectable: Option<Arc<str>>,
    pub(crate) selectable_surface: Option<Arc<str>>,
    pub(crate) selectable_order: Option<u32>,
}

impl TextNode {
    pub fn plain(text: impl Into<String>) -> Self {
        Self::styled(text, Style::default())
    }

    pub fn styled(text: impl Into<String>, style: Style) -> Self {
        Self::from_spans(vec![TextSpan::new(text, style)])
    }

    pub fn from_spans(spans: Vec<TextSpan>) -> Self {
        let mut text = String::new();
        let mut ranges = Vec::with_capacity(spans.len());
        for span in spans {
            let sanitized = sanitize(&span.text);
            let start = text.len();
            text.push_str(&sanitized);
            ranges.push(StyledSpan {
                range: start..text.len(),
                style: span.style,
                hit: span.hit,
            });
        }
        Self {
            text: Arc::from(text),
            spans: ranges,
            wrap: WrapMode::Wrap,
            align: Align::Left,
            hang: 0,
            atoms: Vec::new(),
            selectable: None,
            selectable_surface: None,
            selectable_order: None,
        }
    }

    /// Marks this node as selectable under a stable logical id. Only nodes with
    /// an id are registered in [`crate::TextMap`]; decorations stay unselectable.
    /// Offsets returned by `TextMap` are indices into the sanitized text, so an
    /// editor must keep its draft in the same sanitized form.
    ///
    /// The node forms a selection surface of its own: a drag cannot continue
    /// from this text into another widget.
    pub fn selectable(mut self, id: impl Into<String>) -> Self {
        let id = Arc::<str>::from(id.into());
        self.selectable = Some(Arc::clone(&id));
        self.selectable_surface = Some(id);
        self
    }

    /// One ordered region of a shared selection surface. Virtual lists pass
    /// their item index as `order` so scrolling does not reshuffle an active
    /// selection, and every row of the list must share the same `surface`.
    pub fn selectable_in(
        mut self,
        surface: impl Into<String>,
        id: impl Into<String>,
        order: u32,
    ) -> Self {
        self.selectable = Some(Arc::from(id.into()));
        self.selectable_surface = Some(Arc::from(surface.into()));
        self.selectable_order = Some(order);
        self
    }

    pub const fn wrap(mut self, wrap: WrapMode) -> Self {
        self.wrap = wrap;
        self
    }

    pub const fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    /// 悬挂缩进：只有首行从行首起，其后的每一行都让出这么多列
    pub const fn hang(mut self, hang: u16) -> Self {
        self.hang = hang;
        self
    }

    /// 标记不拆分的字节区间（相对于清洗后的显示文本）：换行保持整段，
    /// 可选区碰到整段扩到整枚
    pub fn keep_together(mut self, ranges: impl IntoIterator<Item = Range<usize>>) -> Self {
        self.atoms = ranges
            .into_iter()
            .filter(|range| range.start < range.end)
            .collect();
        self.atoms.sort_by_key(|range| range.start);
        self
    }

    pub fn atoms(&self) -> &[Range<usize>] {
        &self.atoms
    }

    /// 本节点的悬挂列数
    pub const fn hang_width(&self) -> u16 {
        self.hang
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// 本节点的换行方式。测量与绘制都读它，行高才不会和画出来的东西对不上
    pub const fn wrap_mode(&self) -> WrapMode {
        self.wrap
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedText {
    pub(crate) text: Arc<str>,
    pub(crate) rows: Vec<WrappedRow>,
}

impl WrappedText {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn height(&self) -> u16 {
        u16::try_from(self.rows.len()).unwrap_or(u16::MAX)
    }

    pub fn line_count(&self) -> usize {
        self.rows.len()
    }

    pub fn max_width(&self) -> u16 {
        self.rows.iter().map(|row| row.width).max().unwrap_or(0)
    }

    pub fn line(&self, index: usize) -> Option<String> {
        let row = self.rows.get(index)?;
        let text = self.text.get(row.range.clone())?;
        let mut out = text.to_owned();
        if row.ellipsis {
            out.push_str(ELLIPSIS);
        }
        Some(out)
    }

    /// Row holding the byte `offset`. An offset on a soft break stays with the
    /// row it ends, matching the caret cell `TextMap` reports.
    pub fn row_at(&self, offset: usize) -> usize {
        self.rows
            .iter()
            .rposition(|row| row.range.start <= offset)
            .unwrap_or(0)
    }

    /// Byte range of one row in [`Self::text`].
    pub fn row_range(&self, index: usize) -> Option<Range<usize>> {
        self.rows.get(index).map(|row| row.range.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WrappedRow {
    pub range: Range<usize>,
    pub width: u16,
    /// 这一行相对行首的左缩进（悬挂缩进只加在首行之后的行上）
    pub indent: u16,
    pub ellipsis: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    hash: u64,
    len: usize,
    width: u16,
    mode: WrapMode,
    hang: u16,
    atoms: Vec<Range<usize>>,
}

pub struct TextCache {
    entries: LruCache<CacheKey, CacheEntry>,
    bytes: usize,
    limit: usize,
}

struct CacheEntry {
    wrapped: Arc<WrappedText>,
    cost: usize,
}

/// Bytes an entry keeps alive: its own copy of the text plus one record per
/// wrapped row. Key, `Arc` and table overhead are not counted; they are capped
/// by [`CACHE_ENTRIES`].
fn entry_cost(wrapped: &WrappedText) -> usize {
    wrapped.text.len() + wrapped.rows.len() * std::mem::size_of::<WrappedRow>()
}

impl Default for TextCache {
    fn default() -> Self {
        Self::new()
    }
}

impl TextCache {
    pub fn new() -> Self {
        Self::with_limit(CACHE_BYTES)
    }

    fn with_limit(limit: usize) -> Self {
        Self {
            entries: LruCache::new(NonZeroUsize::new(CACHE_ENTRIES).expect("cache size")),
            bytes: 0,
            limit,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Bytes held by the cached rows.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn height(&mut self, text: &str, width: u16, mode: WrapMode) -> u16 {
        self.wrap(text, width, mode).height()
    }

    pub fn wrap(&mut self, text: &str, width: u16, mode: WrapMode) -> Arc<WrappedText> {
        self.wrap_hanging(text, width, 0, mode)
    }

    /// 按节点自身的换行参数测量；不拆分区间参与排版
    pub fn wrap_node(&mut self, node: &TextNode, width: u16) -> Arc<WrappedText> {
        self.wrap_impl(
            node.text(),
            width,
            node.hang_width(),
            node.wrap_mode(),
            node.atoms(),
        )
    }

    /// 带悬挂缩进的换行：首行占满 `width`，其后各行让出 `hang` 列并收窄预算
    pub fn wrap_hanging(
        &mut self,
        text: &str,
        width: u16,
        hang: u16,
        mode: WrapMode,
    ) -> Arc<WrappedText> {
        self.wrap_impl(text, width, hang, mode, &[])
    }

    fn wrap_impl(
        &mut self,
        text: &str,
        width: u16,
        hang: u16,
        mode: WrapMode,
        atoms: &[Range<usize>],
    ) -> Arc<WrappedText> {
        let key = CacheKey {
            hash: hash_text(text),
            len: text.len(),
            width,
            mode,
            hang,
            atoms: atoms.to_vec(),
        };
        if let Some(entry) = self.entries.get(&key) {
            return Arc::clone(&entry.wrapped);
        }

        let wrapped = Arc::new(layout_text(text, width, hang, mode, atoms));
        let cost = entry_cost(&wrapped);
        // A single text that cannot fit the budget is wrapped on demand every
        // frame instead of evicting everything else on every frame.
        if cost <= self.limit {
            self.evict_until_fits(cost);
            self.entries.put(
                key,
                CacheEntry {
                    wrapped: Arc::clone(&wrapped),
                    cost,
                },
            );
            self.bytes = self.bytes.saturating_add(cost);
        }
        wrapped
    }

    fn evict_until_fits(&mut self, cost: usize) {
        while self.entries.len() >= CACHE_ENTRIES || self.bytes.saturating_add(cost) > self.limit {
            let Some((_, evicted)) = self.entries.pop_lru() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(evicted.cost);
        }
    }
}

fn hash_text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// 文本进渲染树前的清洗：tab 展开、丢弃回车与控制字符；换行保留
pub fn sanitize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' => out.push('\n'),
            '\t' => {
                for _ in 0..TAB_WIDTH {
                    out.push(' ');
                }
            }
            '\r' => {}
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    out
}

fn layout_text(
    text: &str,
    width: u16,
    hang: u16,
    mode: WrapMode,
    atoms: &[Range<usize>],
) -> WrappedText {
    let sanitized: Arc<str> = Arc::from(sanitize(text));
    let mut rows = Vec::new();
    if width == 0 {
        return WrappedText {
            text: sanitized,
            rows,
        };
    }
    // 悬挂列至少给续行留一列，避免极窄窗口里每字形一行
    let hang = hang.min(width.saturating_sub(1));
    let rest = width.saturating_sub(hang);
    let atoms: Vec<Range<usize>> = atoms
        .iter()
        .filter(|range| {
            range.start < range.end
                && range.end <= sanitized.len()
                && sanitized.is_char_boundary(range.start)
                && sanitized.is_char_boundary(range.end)
        })
        .cloned()
        .collect();

    for (offset, paragraph) in split_paragraphs(&sanitized) {
        let available = if rows.is_empty() { width } else { rest };
        match mode {
            WrapMode::NoWrap => {
                let width = display_width(paragraph);
                rows.push(WrappedRow {
                    range: offset..offset + paragraph.len(),
                    width,
                    indent: 0,
                    ellipsis: false,
                });
            }
            WrapMode::Truncate => {
                rows.push(truncate_row(paragraph, offset, available));
            }
            WrapMode::Wrap => {
                wrap_paragraph(paragraph, offset, available, rest, &mut rows, &atoms);
            }
        }
    }

    // 首行之外的行都让出悬挂列；硬换行后新起的段落同样对齐到内容列
    if hang > 0 {
        for row in rows.iter_mut().skip(1) {
            row.indent = hang;
        }
    }

    WrappedText {
        text: sanitized,
        rows,
    }
}

fn split_paragraphs(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0usize;
    text.split('\n').map(move |line| {
        let start = offset;
        offset = offset.saturating_add(line.len()).saturating_add(1);
        (start, line)
    })
}

fn display_width(text: &str) -> u16 {
    u16::try_from(UnicodeWidthStr::width(text)).unwrap_or(u16::MAX)
}

/// Clamp a byte offset to `text` and step back to the previous UTF-8 boundary.
///
/// Slicing at the returned offset never splits a multi-byte character; offsets
/// already on a boundary, including 0 and `text.len()`, stay where they are.
pub fn floor_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn truncate_row(paragraph: &str, offset: usize, width: u16) -> WrappedRow {
    let full_width = display_width(paragraph);
    if full_width <= width {
        return WrappedRow {
            range: offset..offset + paragraph.len(),
            width: full_width,
            indent: 0,
            ellipsis: false,
        };
    }
    if width == 0 {
        return WrappedRow {
            range: offset..offset,
            width: 0,
            indent: 0,
            ellipsis: false,
        };
    }

    let limit = usize::from(width.saturating_sub(display_width(ELLIPSIS)));
    let mut used = 0usize;
    let mut end = 0usize;
    for (start, cluster) in paragraph.grapheme_indices(true) {
        let cluster_width = UnicodeWidthStr::width(cluster);
        if used.saturating_add(cluster_width) > limit {
            break;
        }
        used = used.saturating_add(cluster_width);
        end = start.saturating_add(cluster.len());
    }

    WrappedRow {
        range: offset..offset + end,
        width: u16::try_from(used.saturating_add(display_width(ELLIPSIS) as usize))
            .unwrap_or(u16::MAX),
        indent: 0,
        ellipsis: true,
    }
}

fn wrap_paragraph(
    paragraph: &str,
    offset: usize,
    first_width: u16,
    rest_width: u16,
    rows: &mut Vec<WrappedRow>,
    atoms: &[Range<usize>],
) {
    let clusters: Vec<(usize, usize, usize)> = paragraph
        .grapheme_indices(true)
        .map(|(start, cluster)| {
            (
                start,
                start.saturating_add(cluster.len()),
                UnicodeWidthStr::width(cluster),
            )
        })
        .collect();
    if clusters.is_empty() {
        rows.push(WrappedRow {
            range: offset..offset,
            width: 0,
            indent: 0,
            ellipsis: false,
        });
        return;
    }

    // 不拆分区间换算到本段的 cluster 下标区间；跨段的截在段内
    let atom_spans: Vec<(usize, usize)> = atoms
        .iter()
        .filter_map(|atom| {
            let start = atom.start.checked_sub(offset)?.min(paragraph.len());
            let end = atom.end.checked_sub(offset)?.min(paragraph.len());
            if end <= start {
                return None;
            }
            let first = clusters
                .iter()
                .position(|(_, cluster_end, _)| *cluster_end > start)?;
            let last = clusters
                .iter()
                .position(|(cluster_start, _, _)| *cluster_start >= end)
                .unwrap_or(clusters.len());
            (first < last).then_some((first, last))
        })
        .collect();

    let breaks: Vec<usize> = linebreaks(paragraph)
        .filter_map(|(index, opportunity)| {
            (!matches!(opportunity, BreakOpportunity::Mandatory) || index < paragraph.len())
                .then_some(index)
        })
        .collect();
    let widths: Vec<usize> = std::iter::once(0)
        .chain(clusters.iter().scan(0usize, |sum, (_, _, width)| {
            *sum = sum.saturating_add(*width);
            Some(*sum)
        }))
        .collect();

    let mut line_start = 0usize;
    let mut index = 0usize;
    let mut skip_leading_space = false;
    let mut width = usize::from(first_width);

    while index < clusters.len() {
        if skip_leading_space && index == line_start {
            if is_break_space(paragraph, clusters[index].0, clusters[index].1) {
                line_start = line_start.saturating_add(1);
                index = index.saturating_add(1);
                continue;
            }
            skip_leading_space = false;
        }

        let cluster_width = clusters[index].2;
        let line_width = widths[index].saturating_sub(widths[line_start]);
        if line_width.saturating_add(cluster_width) <= width {
            index = index.saturating_add(1);
            continue;
        }

        if index == line_start {
            push_cluster_row(paragraph, &clusters, offset, line_start, index + 1, rows);
            line_start = index.saturating_add(1);
            index = line_start;
            skip_leading_space = false;
            width = usize::from(rest_width);
            continue;
        }

        // 放不下的落在不拆分区间内部：整段挪到下一行；整枚比整行宽才强制拆
        if let Some((first, _)) = atom_spans
            .iter()
            .copied()
            .find(|(first, last)| *first < index && index < *last)
            && first > line_start
        {
            push_cluster_row(paragraph, &clusters, offset, line_start, first, rows);
            line_start = first;
            index = first;
            skip_leading_space = false;
            width = usize::from(rest_width);
            continue;
        }

        if let Some(next_start) = break_before(
            paragraph,
            &clusters,
            &breaks,
            &atom_spans,
            line_start,
            index,
        ) {
            push_cluster_row(paragraph, &clusters, offset, line_start, next_start, rows);
            line_start = next_start;
            skip_leading_space = false;
            width = usize::from(rest_width);
            continue;
        }

        push_cluster_row(paragraph, &clusters, offset, line_start, index, rows);
        line_start = index;
        skip_leading_space = true;
        width = usize::from(rest_width);
    }

    if line_start < clusters.len() {
        push_cluster_row(
            paragraph,
            &clusters,
            offset,
            line_start,
            clusters.len(),
            rows,
        );
    }
}

fn break_before(
    paragraph: &str,
    clusters: &[(usize, usize, usize)],
    breaks: &[usize],
    atoms: &[(usize, usize)],
    line_start: usize,
    current: usize,
) -> Option<usize> {
    let line_start_byte = clusters[line_start].0;
    let mut current_start = clusters[current].0;
    loop {
        let position = breaks.partition_point(|break_at| *break_at <= current_start);
        if position == 0 {
            return None;
        }
        let candidate = breaks[position - 1];
        if candidate <= line_start_byte {
            return None;
        }
        let next = clusters
            .partition_point(|(start, _, _)| *start < candidate)
            .min(current);
        if next <= line_start {
            return None;
        }
        // 断点落在不拆分区间内部：退到整段开头再找断点
        if let Some((first, _)) = atoms
            .iter()
            .copied()
            .find(|(first, last)| *first < next && next < *last)
        {
            let start = clusters[first].0;
            if start <= line_start_byte {
                return None;
            }
            current_start = start;
            continue;
        }
        return (candidate <= paragraph.len()).then_some(next);
    }
}

fn is_break_space(paragraph: &str, start: usize, end: usize) -> bool {
    paragraph
        .get(start..end)
        .is_some_and(|cluster| cluster.chars().all(char::is_whitespace))
}

fn push_cluster_row(
    paragraph: &str,
    clusters: &[(usize, usize, usize)],
    offset: usize,
    start: usize,
    end: usize,
    rows: &mut Vec<WrappedRow>,
) {
    let byte_start = clusters[start].0;
    let byte_end = clusters
        .get(end)
        .map(|(start, _, _)| *start)
        .unwrap_or(paragraph.len());
    let width = clusters[start..end]
        .iter()
        .map(|(_, _, width)| *width)
        .sum::<usize>();
    rows.push(WrappedRow {
        range: offset + byte_start..offset + byte_end,
        width: u16::try_from(width).unwrap_or(u16::MAX),
        indent: 0,
        ellipsis: false,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_words_wrap_on_spaces() {
        let mut cache = TextCache::new();
        let wrapped = cache.wrap("hello world", 5, WrapMode::Wrap);
        assert_eq!(wrapped.height(), 2);
        assert_eq!(wrapped.line(0).as_deref(), Some("hello"));
        assert_eq!(wrapped.line(1).as_deref(), Some("world"));
    }

    #[test]
    fn cjk_wraps_between_graphemes() {
        let mut cache = TextCache::new();
        let wrapped = cache.wrap("你好世界", 4, WrapMode::Wrap);
        assert_eq!(wrapped.height(), 2);
        assert_eq!(wrapped.line(0).as_deref(), Some("你好"));
        assert_eq!(wrapped.line(1).as_deref(), Some("世界"));
    }

    #[test]
    fn emoji_zwj_sequence_is_not_split() {
        let mut cache = TextCache::new();
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let wrapped = cache.wrap(family, 2, WrapMode::Wrap);
        assert_eq!(wrapped.height(), 1);
        assert_eq!(wrapped.line(0).as_deref(), Some(family));
    }

    #[test]
    fn tabs_expand_and_control_characters_are_dropped() {
        let mut cache = TextCache::new();
        let wrapped = cache.wrap("a\tb\u{7}c", 8, WrapMode::NoWrap);
        assert_eq!(wrapped.line(0).as_deref(), Some("a    bc"));
    }

    #[test]
    fn truncate_reserves_one_cell_for_the_ellipsis() {
        let mut cache = TextCache::new();
        let wrapped = cache.wrap("abcdef", 5, WrapMode::Truncate);
        assert_eq!(wrapped.height(), 1);
        assert_eq!(wrapped.line(0).as_deref(), Some("abcd…"));
    }

    #[test]
    fn hard_newlines_are_preserved() {
        let mut cache = TextCache::new();
        let wrapped = cache.wrap("a\n\nb", 10, WrapMode::Wrap);
        assert_eq!(wrapped.height(), 3);
        assert_eq!(wrapped.line(1).as_deref(), Some(""));
    }

    #[test]
    fn hanging_indent_shifts_and_narrows_continuation_rows() {
        let mut cache = TextCache::new();
        let wrapped = cache.wrap_hanging("1. alpha beta gamma", 12, 3, WrapMode::Wrap);
        assert_eq!(wrapped.height(), 3);
        let lines: Vec<String> = (0..wrapped.line_count())
            .filter_map(|index| wrapped.line(index))
            .map(|line| line.trim_end().to_owned())
            .collect();
        assert_eq!(
            lines.iter().map(String::as_str).collect::<Vec<_>>(),
            ["1. alpha", "beta", "gamma"]
        );
        assert_eq!(wrapped.rows[0].indent, 0);
        assert_eq!(wrapped.rows[1].indent, 3);
        assert_eq!(wrapped.rows[2].indent, 3);
    }

    #[test]
    fn a_hanging_paragraph_after_a_hard_break_keeps_the_indent() {
        let mut cache = TextCache::new();
        let wrapped = cache.wrap_hanging("head\nbody", 20, 4, WrapMode::Wrap);
        assert_eq!(wrapped.height(), 2);
        assert_eq!(wrapped.line(1).as_deref(), Some("body"));
        assert_eq!(wrapped.rows[1].indent, 4);
    }

    #[test]
    fn offsets_map_to_the_row_that_shows_them() {
        let mut cache = TextCache::new();
        let wrapped = cache.wrap("hello world", 5, WrapMode::Wrap);
        assert_eq!(wrapped.row_at(0), 0);
        assert_eq!(wrapped.row_at(5), 0, "a soft break stays with its row");
        assert_eq!(wrapped.row_at(6), 1);
        assert_eq!(wrapped.row_at(usize::MAX), 1);
    }

    #[test]
    fn cache_keeps_at_most_the_entry_budget() {
        let mut cache = TextCache::new();
        for index in 0..CACHE_ENTRIES + 10 {
            cache.wrap(&format!("unique text {index}"), 40, WrapMode::Wrap);
        }
        assert!(cache.len() <= CACHE_ENTRIES);
        assert!(cache.bytes() <= CACHE_BYTES);
    }

    #[test]
    fn cache_evicts_in_lru_order() {
        // Each 10-byte one-row entry costs 10 + one row record, so the budget
        // below holds exactly two of them.
        let mut cache = TextCache::with_limit(2 * (10 + std::mem::size_of::<WrappedRow>()));
        let first = cache.wrap("aaaaaaaaaa", 10, WrapMode::Wrap);
        let second = cache.wrap("bbbbbbbbbb", 10, WrapMode::Wrap);
        assert!(Arc::ptr_eq(
            &first,
            &cache.wrap("aaaaaaaaaa", 10, WrapMode::Wrap)
        ));

        cache.wrap("cccccccccc", 10, WrapMode::Wrap);
        assert!(!Arc::ptr_eq(
            &second,
            &cache.wrap("bbbbbbbbbb", 10, WrapMode::Wrap)
        ));
    }

    #[test]
    fn a_text_larger_than_the_budget_is_not_cached() {
        let mut cache = TextCache::with_limit(64);
        cache.wrap(&"a".repeat(100), 200, WrapMode::Wrap);
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.bytes(), 0);
    }

    #[test]
    fn same_text_and_width_reuses_the_cached_rows() {
        let mut cache = TextCache::new();
        let first = cache.wrap("cache me", 8, WrapMode::Wrap);
        let second = cache.wrap("cache me", 8, WrapMode::Wrap);
        assert_eq!(first, second);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn a_boundary_offset_keeps_byte_offsets_intact() {
        assert_eq!(floor_boundary("abc", 0), 0);
        assert_eq!(floor_boundary("abc", 2), 2);
        assert_eq!(floor_boundary("abc", 3), 3);
        assert_eq!(floor_boundary("", 4), 0);
        assert_eq!(floor_boundary("aé你", 1), 1);
        assert_eq!(floor_boundary("aé你", 3), 3);
        assert_eq!(floor_boundary("aé你", 6), 6);
    }

    #[test]
    fn an_offset_inside_a_character_steps_back_to_its_boundary() {
        let text = "aé你";
        assert_eq!(floor_boundary(text, 2), 1);
        assert_eq!(floor_boundary(text, 4), 3);
        assert_eq!(floor_boundary(text, 5), 3);
        assert_eq!(floor_boundary(text, usize::MAX), text.len());
        for offset in 0..=text.len() {
            assert!(text.is_char_boundary(floor_boundary(text, offset)));
        }
    }

    #[test]
    fn an_atom_moves_to_the_next_row_whole() {
        let mut cache = TextCache::new();
        let text = "hi @skill:download-by now";
        let atom = 3..3 + "@skill:download-by".len();
        let node = TextNode::styled(text, Style::default()).keep_together([atom]);
        let wrapped = cache.wrap_node(&node, 18);
        let lines: Vec<String> = (0..wrapped.line_count())
            .filter_map(|index| wrapped.line(index))
            .map(|line| line.trim_end().to_owned())
            .collect();
        assert_eq!(
            lines,
            ["hi", "@skill:download-by", "now"],
            "连字符处有断点也不能拆开 atom"
        );
    }

    #[test]
    fn an_atom_wider_than_the_row_still_wraps_terminating() {
        let mut cache = TextCache::new();
        let text = "@skill:review";
        let node =
            TextNode::styled(text, Style::default()).keep_together(std::iter::once(0..text.len()));
        let wrapped = cache.wrap_node(&node, 6);
        assert!(wrapped.height() > 1);
        let joined: String = (0..wrapped.line_count())
            .filter_map(|index| wrapped.line(index))
            .collect();
        assert_eq!(joined, text);
    }
}
