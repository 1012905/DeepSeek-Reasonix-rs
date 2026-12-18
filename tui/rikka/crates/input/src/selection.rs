//! Logical text selection over a frame's [`TextMap`].
//!
//! Anchors stay in source coordinates so scrolling and streaming never move
//! what was selected. A selection is confined to the surface it started on, so
//! a drag out of the transcript cannot select the input card. Screen rows are
//! recomputed every frame for the highlight; only rows painted in the current
//! frame have a position and can be highlighted.
//!
//! Selecting and copying are separate steps: a gesture only paints a
//! selection, and right click (or Ctrl+C) is what copies and clears it.

use std::cmp::{Ordering, max, min};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use tui_core::{HighlightSpan, TextBreak, TextMap, TextPoint, TextRow, floor_boundary};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::word;

const CACHE_MAX_ROWS: usize = 100_000;
const CACHE_MAX_BYTES: usize = 64 << 20;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SelectionMode {
    #[default]
    Char,
    Word,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyFailure {
    Changed,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusMove {
    Left,
    Right,
    Up,
    Down,
    LineStart,
    LineEnd,
}

#[derive(Debug, Clone)]
struct Span {
    lo: TextPoint,
    hi: TextPoint,
    kind: SelectionMode,
}

#[derive(Debug, Clone)]
struct CachedRegion {
    flow: u32,
    text: Arc<str>,
    rows: Vec<TextRow>,
    atoms: Vec<Range<usize>>,
}

#[derive(Debug, Clone, Default)]
struct SelectionCache {
    regions: HashMap<String, CachedRegion>,
    rows: usize,
    bytes: usize,
    /// Flow span the cache had to drop. A copy reaching into it cannot be
    /// reconstructed and is refused rather than shortened.
    refused: Option<(u32, u32)>,
}

struct RegionView<'a> {
    text: &'a str,
    flow: u32,
    rows: &'a [TextRow],
    atoms: &'a [Range<usize>],
}

struct SelectedRegion {
    id: String,
    start: usize,
    end: usize,
}

#[derive(Debug, Clone, Default)]
pub struct TextSelection {
    anchor: Option<TextPoint>,
    focus: Option<TextPoint>,
    mode: SelectionMode,
    dragging: bool,
    anchor_span: Option<Span>,
    /// Surface the selection started on; regions from other widgets never join.
    surface: Option<Arc<str>>,
    cache: SelectionCache,
    baseline: Option<String>,
}

impl TextSelection {
    pub fn is_active(&self) -> bool {
        self.anchor.is_some() && self.focus.is_some()
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    pub fn surface(&self) -> Option<&str> {
        self.surface.as_deref()
    }

    pub fn mode(&self) -> SelectionMode {
        self.mode
    }

    pub fn anchor(&self) -> Option<&TextPoint> {
        self.anchor.as_ref()
    }

    pub fn focus(&self) -> Option<&TextPoint> {
        self.focus.as_ref()
    }

    pub fn clear(&mut self) {
        self.anchor = None;
        self.focus = None;
        self.mode = SelectionMode::Char;
        self.dragging = false;
        self.anchor_span = None;
        self.surface = None;
        self.cache = SelectionCache::default();
        self.baseline = None;
    }

    /// Enters `surface`, dropping cached rows when the gesture moved to another
    /// widget. The cache only ever holds the active surface.
    fn enter_surface(&mut self, surface: Arc<str>) {
        if self.surface.as_deref() != Some(surface.as_ref()) {
            self.cache = SelectionCache::default();
        }
        self.surface = Some(surface);
    }

    fn in_surface(&self, surface: &str) -> bool {
        self.surface.as_deref().is_none_or(|scope| scope == surface)
    }

    /// Snapshots the visible regions so rows that scroll out mid-gesture stay
    /// copyable. Movement is the only trigger: frames the gesture never crossed
    /// stay out of the cache.
    fn remember(&mut self, texts: &TextMap) {
        let Some(surface) = self.surface.as_deref() else {
            return;
        };
        for region in texts.regions() {
            if region.surface.as_ref() == surface {
                self.cache.observe(region);
            }
        }
    }

    /// Starts a mouse gesture at `point`, dropping any earlier selection.
    pub fn start(&mut self, texts: &TextMap, point: TextPoint) {
        self.clear();
        let Some(surface) = region_surface(texts, &point.region) else {
            return;
        };
        self.surface = Some(surface);
        self.anchor = Some(point.clone());
        self.focus = Some(point);
        self.dragging = true;
        self.remember(texts);
        self.rebaseline(texts);
    }

    /// Extends a selection from `anchor` without dropping regions observed
    /// earlier in the gesture: Shift+click and keyboard start from a caret.
    /// An anchor from another surface is dropped, so a Shift+click never
    /// merges two widgets.
    pub fn start_from(&mut self, texts: &TextMap, anchor: TextPoint, focus: TextPoint) {
        let Some(surface) = region_surface(texts, &focus.region) else {
            return;
        };
        // A live anchor must sit on the focus surface; a cached anchor is only
        // valid while the selection still is on that surface.
        let same_surface = match region_surface(texts, &anchor.region) {
            Some(anchor_surface) => anchor_surface == surface,
            None => {
                self.surface.as_deref() == Some(surface.as_ref())
                    && self.cache.regions.contains_key(&anchor.region)
            }
        };
        self.enter_surface(surface);
        self.anchor = Some(if same_surface { anchor } else { focus.clone() });
        self.focus = Some(focus);
        self.mode = SelectionMode::Char;
        self.anchor_span = None;
        self.dragging = false;
        self.remember(texts);
        self.rebaseline(texts);
    }

    pub fn start_span(
        &mut self,
        texts: &TextMap,
        lo: TextPoint,
        hi: TextPoint,
        mode: SelectionMode,
    ) {
        self.clear();
        let Some(surface) = region_surface(texts, &lo.region) else {
            return;
        };
        self.surface = Some(surface);
        self.anchor = Some(lo.clone());
        self.focus = Some(hi.clone());
        self.mode = mode;
        self.anchor_span = Some(Span { lo, hi, kind: mode });
        self.remember(texts);
        self.rebaseline(texts);
    }

    pub fn extend(&mut self, texts: &TextMap, point: TextPoint) {
        if !self.accepts(texts, &point.region) {
            return;
        }
        self.focus = Some(point);
        self.mode = SelectionMode::Char;
        self.anchor_span = None;
        self.remember(texts);
        self.rebaseline(texts);
    }

    pub fn extend_word(&mut self, texts: &TextMap, point: TextPoint) {
        if !self.accepts(texts, &point.region) {
            return;
        }
        let Some((lo, hi)) = self.word_span(texts, &point) else {
            return;
        };
        let Some(anchor) = self.anchor.clone() else {
            return;
        };
        if let Some(span) = self.anchor_span.clone()
            && span.kind == SelectionMode::Word
        {
            let before = self
                .order(texts, &lo, &span.lo)
                .is_some_and(|order| order == Ordering::Less);
            if before {
                self.anchor = Some(lo);
                self.focus = Some(span.hi);
            } else {
                self.anchor = Some(span.lo);
                self.focus = Some(hi);
            }
            self.remember(texts);
            self.rebaseline(texts);
            return;
        }
        let before = self
            .order(texts, &lo, &anchor)
            .is_some_and(|order| order == Ordering::Less);
        self.focus = Some(if before { lo } else { hi });
        self.remember(texts);
        self.rebaseline(texts);
    }

    pub fn extend_line(&mut self, texts: &TextMap, point: TextPoint) {
        if !self.accepts(texts, &point.region) {
            return;
        }
        let Some((lo, hi)) = self.line_span(texts, &point) else {
            return;
        };
        let Some(anchor) = self.anchor.clone() else {
            return;
        };
        if let Some(span) = self.anchor_span.clone()
            && span.kind == SelectionMode::Line
        {
            let before = self
                .order(texts, &lo, &span.lo)
                .is_some_and(|order| order == Ordering::Less);
            if before {
                self.anchor = Some(lo);
                self.focus = Some(span.hi);
            } else {
                self.anchor = Some(span.lo);
                self.focus = Some(hi);
            }
            self.remember(texts);
            self.rebaseline(texts);
            return;
        }
        let before = self
            .order(texts, &lo, &anchor)
            .is_some_and(|order| order == Ordering::Less);
        self.focus = Some(if before { lo } else { hi });
        self.remember(texts);
        self.rebaseline(texts);
    }

    pub fn word_span(&self, texts: &TextMap, point: &TextPoint) -> Option<(TextPoint, TextPoint)> {
        let view = self.region_data(texts, &point.region)?;
        let offset = floor_boundary(view.text, point.offset);
        let span = word::bounds(view.text, view.rows, offset);
        let (start, end) = expand_over_atoms(view.atoms, span.start, span.end);
        let range = clamp_to_visible_row(view.rows, start..end);
        Some((
            TextPoint {
                region: point.region.clone(),
                offset: range.start,
            },
            TextPoint {
                region: point.region.clone(),
                offset: range.end,
            },
        ))
    }

    pub fn line_span(&self, texts: &TextMap, point: &TextPoint) -> Option<(TextPoint, TextPoint)> {
        let view = self.region_data(texts, &point.region)?;
        let offset = floor_boundary(view.text, point.offset);
        let range = line_bounds(view.text, offset);
        let end = view
            .rows
            .iter()
            .filter(|row| row.range.start <= range.end && row.range.end >= range.start)
            .filter(|row| row.ellipsis)
            .map(|row| row.range.end)
            .min()
            .unwrap_or(range.end);
        let range = range.start..max(range.start, end);
        Some((
            TextPoint {
                region: point.region.clone(),
                offset: range.start,
            },
            TextPoint {
                region: point.region.clone(),
                offset: range.end,
            },
        ))
    }

    /// Ends the drag. The baseline stays at the last movement, so text replaced
    /// between the gesture and the copy is still refused.
    pub fn settle(&mut self) {
        self.dragging = false;
    }

    /// Copies the current selection and clears it — a copied selection is done.
    /// A selection whose text changed since the last movement is refused and
    /// cleared instead of shipping replacement content.
    pub fn copy(&mut self, texts: &TextMap) -> Result<String, CopyFailure> {
        let result = self.checked_text(texts);
        self.clear();
        result
    }

    /// Takes a fresh baseline after a user movement, so a stationary selection
    /// can be checked against the text the user actually selected.
    fn rebaseline(&mut self, texts: &TextMap) {
        self.baseline = self.selected_text(texts);
    }

    fn checked_text(&mut self, texts: &TextMap) -> Result<String, CopyFailure> {
        let text = self.selected_text(texts).ok_or(CopyFailure::Unavailable)?;
        if let Some(baseline) = &self.baseline
            && baseline != &text
        {
            self.clear();
            return Err(CopyFailure::Changed);
        }
        self.baseline = Some(text.clone());
        Ok(text)
    }

    pub fn move_focus(&mut self, texts: &TextMap, movement: FocusMove) {
        let Some(focus) = self.focus.clone() else {
            return;
        };
        let Some(step) = self.focus_step(texts, &focus, movement) else {
            return;
        };
        self.focus = Some(step);
        self.mode = SelectionMode::Char;
        self.anchor_span = None;
        self.remember(texts);
        self.rebaseline(texts);
    }

    pub fn spans(&self, texts: &TextMap) -> Vec<HighlightSpan> {
        let Some(selected) = self.selected_regions(texts) else {
            return Vec::new();
        };
        let mut spans = Vec::new();
        for selected in selected {
            // Highlight geometry must come from this frame: a row that scrolled
            // out has no current position and must not paint over other cells.
            let Some(region) = texts.region(&selected.id) else {
                continue;
            };
            spans.extend(region.spans_for(selected.start..selected.end));
        }
        spans
    }

    fn selected_text(&self, texts: &TextMap) -> Option<String> {
        let selected = self.selected_regions(texts)?;
        let mut out = String::new();
        for region in selected {
            let view = self.region_data(texts, &region.id)?;
            // 行表只有视口画得出的那几行：首尾之外照原文补回来，跨屏拖选的
            // 复制才是完整的一段
            let (Some(first), Some(last)) = (view.rows.first(), view.rows.last()) else {
                // 没有行就拼不出换行，宁可整段拒绝，也不能悄悄少一段
                return None;
            };
            let mut piece = String::new();
            if region.start < first.range.start {
                piece.push_str(view.text.get(region.start..first.range.start)?);
            }
            for (index, row) in view.rows.iter().enumerate() {
                let start = max(region.start, row.range.start);
                let end = min(region.end, row.range.end);
                if end <= start {
                    continue;
                }
                let start = floor_boundary(view.text, start);
                let end = floor_boundary(view.text, end);
                if end <= start {
                    continue;
                }
                if let Some(slice) = view.text.get(start..end) {
                    piece.push_str(slice);
                }
                if row.break_after == TextBreak::Hard
                    && index + 1 < view.rows.len()
                    && region.end > row.range.end
                {
                    piece.push('\n');
                }
            }
            if region.end > last.range.end {
                piece.push_str(view.text.get(last.range.end..region.end)?);
            }
            if piece.is_empty() {
                continue;
            }
            if !out.is_empty() && !out.ends_with('\n') && !piece.starts_with('\n') {
                out.push('\n');
            }
            out.push_str(&piece);
        }
        if out.is_empty() {
            return None;
        }
        Some(trim_trailing_space(&out))
    }

    fn selected_regions(&self, texts: &TextMap) -> Option<Vec<SelectedRegion>> {
        let anchor = self.anchor.as_ref()?;
        let focus = self.focus.as_ref()?;
        let (start, end) = match self.order(texts, anchor, focus)? {
            Ordering::Less | Ordering::Equal => (anchor, focus),
            Ordering::Greater => (focus, anchor),
        };
        let start_flow = self.region_flow(texts, &start.region)?;
        let end_flow = self.region_flow(texts, &end.region)?;
        if self.cache.refuses(start_flow, end_flow) {
            return None;
        }
        let ids = self.ordered_ids(texts);

        let mut selected = Vec::new();
        for (flow, id) in ids {
            if flow < start_flow || flow > end_flow {
                continue;
            }
            let Some(view) = self.region_data(texts, &id) else {
                continue;
            };
            // 首/末 region 的另一头是「整段被选中」：region 可能比视口高，行表
            // 只有看得见的那几行，边界得按全文取，否则复制会少一截
            let (region_start, region_end) = if start_flow == end_flow {
                (min(start.offset, end.offset), max(start.offset, end.offset))
            } else if flow == start_flow {
                (start.offset, view.text.len())
            } else if flow == end_flow {
                (0, end.offset)
            } else {
                (0, view.text.len())
            };
            let region_start = floor_boundary(view.text, region_start);
            let region_end = floor_boundary(view.text, region_end);
            let (region_start, region_end) =
                expand_over_atoms(view.atoms, region_start, region_end);
            if region_end <= region_start {
                continue;
            }
            selected.push(SelectedRegion {
                id,
                start: region_start,
                end: region_end,
            });
        }
        if selected.is_empty() {
            None
        } else {
            Some(selected)
        }
    }

    fn order(&self, texts: &TextMap, left: &TextPoint, right: &TextPoint) -> Option<Ordering> {
        let left_flow = self.region_flow(texts, &left.region)?;
        let right_flow = self.region_flow(texts, &right.region)?;
        Some(
            left_flow
                .cmp(&right_flow)
                .then(left.offset.cmp(&right.offset)),
        )
    }

    fn ordered_ids(&self, texts: &TextMap) -> Vec<(u32, String)> {
        let Some(surface) = self.surface.as_deref() else {
            return Vec::new();
        };
        let mut ids: Vec<(u32, String)> = texts
            .regions()
            .iter()
            .filter(|region| region.surface.as_ref() == surface)
            .map(|region| (region.flow, region.id.clone()))
            .collect();
        let mut seen: HashSet<String> = ids.iter().map(|(_, id)| id.clone()).collect();
        for (id, region) in &self.cache.regions {
            if seen.insert(id.clone()) {
                ids.push((region.flow, id.clone()));
            }
        }
        ids.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        ids
    }

    fn region_flow(&self, texts: &TextMap, id: &str) -> Option<u32> {
        if let Some(region) = texts.region(id) {
            return self
                .in_surface(region.surface.as_ref())
                .then_some(region.flow);
        }
        self.cache.regions.get(id).map(|region| region.flow)
    }

    fn region_data<'a>(&'a self, texts: &'a TextMap, id: &str) -> Option<RegionView<'a>> {
        if let Some(region) = texts.region(id) {
            if !self.in_surface(region.surface.as_ref()) {
                return None;
            }
            return Some(RegionView {
                text: region.text.as_ref(),
                flow: region.flow,
                rows: &region.rows,
                atoms: &region.atoms,
            });
        }
        self.cache.regions.get(id).map(|region| RegionView {
            text: region.text.as_ref(),
            flow: region.flow,
            rows: &region.rows,
            atoms: &region.atoms,
        })
    }

    /// Whether a gesture may take `id` as its next focus: it must be painted in
    /// this frame and belong to the surface the gesture started on.
    fn accepts(&self, texts: &TextMap, id: &str) -> bool {
        texts
            .region(id)
            .is_some_and(|region| self.in_surface(region.surface.as_ref()))
    }

    fn focus_step(
        &self,
        texts: &TextMap,
        focus: &TextPoint,
        movement: FocusMove,
    ) -> Option<TextPoint> {
        let view = self.region_data(texts, &focus.region)?;
        let offset = floor_boundary(view.text, focus.offset);
        let offset = match movement {
            FocusMove::Left => {
                let step = view.text[..offset]
                    .grapheme_indices(true)
                    .next_back()
                    .map(|(index, _)| index);
                match step {
                    Some(step) => step,
                    None => {
                        let previous = self.adjacent_region(texts, view.flow, false)?;
                        let previous_view = self.region_data(texts, &previous)?;
                        return Some(TextPoint {
                            region: previous,
                            offset: previous_view.rows.last()?.range.end,
                        });
                    }
                }
            }
            FocusMove::Right => {
                let step = view.text[offset..]
                    .grapheme_indices(true)
                    .next()
                    .map(|(index, grapheme)| offset + index + grapheme.len());
                match step {
                    Some(step) => step,
                    None => {
                        let next = self.adjacent_region(texts, view.flow, true)?;
                        let next_view = self.region_data(texts, &next)?;
                        return Some(TextPoint {
                            region: next,
                            offset: next_view.rows.first()?.range.start,
                        });
                    }
                }
            }
            FocusMove::LineStart => line_bounds(view.text, offset).start,
            FocusMove::LineEnd => {
                let range = line_bounds(view.text, offset);
                view.rows
                    .iter()
                    .filter(|row| row.range.start <= range.end && row.range.end >= range.start)
                    .filter(|row| row.ellipsis)
                    .map(|row| row.range.end)
                    .min()
                    .unwrap_or(range.end)
            }
            FocusMove::Up | FocusMove::Down => {
                let row_index = view
                    .rows
                    .iter()
                    .position(|row| row.range.start <= offset && offset <= row.range.end)?;
                let target = match movement {
                    FocusMove::Up => row_index.checked_sub(1),
                    _ => (row_index + 1 < view.rows.len()).then_some(row_index + 1),
                };
                match target {
                    Some(index) => {
                        let row = view.rows.get(index)?;
                        offset_at_column(
                            view.text,
                            row,
                            display_column(view.text, &view.rows[row_index], offset),
                        )
                    }
                    None => {
                        let other =
                            self.adjacent_region(texts, view.flow, movement == FocusMove::Down)?;
                        let other_view = self.region_data(texts, &other)?;
                        let row = if movement == FocusMove::Down {
                            other_view.rows.first()?
                        } else {
                            other_view.rows.last()?
                        };
                        let column = display_column(view.text, &view.rows[row_index], offset);
                        let offset = offset_at_column(other_view.text, row, column);
                        return Some(TextPoint {
                            region: other,
                            offset,
                        });
                    }
                }
            }
        };
        Some(TextPoint {
            region: focus.region.clone(),
            offset,
        })
    }

    fn adjacent_region(&self, texts: &TextMap, flow: u32, after: bool) -> Option<String> {
        let ids = self.ordered_ids(texts);
        if after {
            ids.into_iter()
                .find(|(candidate, _)| *candidate > flow)
                .map(|(_, id)| id)
        } else {
            ids.into_iter()
                .rfind(|(candidate, _)| *candidate < flow)
                .map(|(_, id)| id)
        }
    }
}

impl SelectionCache {
    fn observe(&mut self, region: &tui_core::TextRegion) {
        let (old_rows, old_bytes) = self.regions.get(&region.id).map_or((0, 0), |old| {
            (old.rows.len(), region_cost(&old.text, &old.rows))
        });
        let rows = self
            .rows
            .saturating_sub(old_rows)
            .saturating_add(region.rows.len());
        let bytes = self
            .bytes
            .saturating_sub(old_bytes)
            .saturating_add(region_cost(&region.text, &region.rows));
        if rows > CACHE_MAX_ROWS || bytes > CACHE_MAX_BYTES {
            self.refused = Some(match self.refused {
                Some((from, to)) => (from.min(region.flow), to.max(region.flow)),
                None => (region.flow, region.flow),
            });
            return;
        }
        self.rows = rows;
        self.bytes = bytes;
        self.regions.insert(
            region.id.clone(),
            CachedRegion {
                flow: region.flow,
                text: Arc::clone(&region.text),
                rows: region.rows.clone(),
                atoms: region.atoms.clone(),
            },
        );
    }

    /// Reports whether a selection spanning `lo..=hi` crosses content the cache
    /// could not keep.
    fn refuses(&self, lo: u32, hi: u32) -> bool {
        self.refused
            .is_some_and(|(from, to)| from <= hi && lo <= to)
    }
}

fn region_cost(text: &str, rows: &[TextRow]) -> usize {
    text.len()
        .saturating_add(rows.len().saturating_mul(std::mem::size_of::<TextRow>()))
}

fn region_surface(texts: &TextMap, id: &str) -> Option<Arc<str>> {
    texts.region(id).map(|region| Arc::clone(&region.surface))
}

/// 选区区间碰到不拆分区间时扩到整枚；连续区间一并扩到稳定
fn expand_over_atoms(atoms: &[Range<usize>], start: usize, end: usize) -> (usize, usize) {
    let (mut lo, mut hi) = (start, end);
    if hi <= lo {
        return (lo, hi);
    }
    loop {
        let mut changed = false;
        for atom in atoms {
            if atom.start < hi && lo < atom.end {
                if atom.start < lo {
                    lo = atom.start;
                    changed = true;
                }
                if atom.end > hi {
                    hi = atom.end;
                    changed = true;
                }
            }
        }
        if !changed {
            return (lo, hi);
        }
    }
}

fn clamp_to_visible_row(rows: &[TextRow], range: Range<usize>) -> Range<usize> {
    let start = rows
        .iter()
        .find(|row| row.range.end >= range.start)
        .map(|row| max(range.start, row.range.start))
        .unwrap_or(range.start);
    let end = rows
        .iter()
        .filter(|row| row.range.start <= range.end && row.range.end >= range.start)
        .filter(|row| row.ellipsis)
        .map(|row| row.range.end)
        .min()
        .unwrap_or(range.end);
    let end = rows
        .last()
        .map(|row| min(end, row.range.end))
        .unwrap_or(end);
    start..max(start, end)
}

fn trim_trailing_space(text: &str) -> String {
    text.split('\n')
        .map(|line| line.trim_end_matches([' ', '\t']))
        .collect::<Vec<_>>()
        .join("\n")
}

fn line_bounds(text: &str, offset: usize) -> Range<usize> {
    let offset = floor_boundary(text, offset);
    let start = text[..offset]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    let end = text[offset..]
        .find('\n')
        .map(|index| offset + index)
        .unwrap_or(text.len());
    start..end
}

fn display_column(text: &str, row: &TextRow, offset: usize) -> u16 {
    let start = max(row.range.start, min(offset, row.range.end));
    let Some(slice) = text.get(row.range.start..start) else {
        return 0;
    };
    u16::try_from(UnicodeWidthStr::width(slice)).unwrap_or(u16::MAX)
}

fn offset_at_column(text: &str, row: &TextRow, column: u16) -> usize {
    let mut width = 0u16;
    let Some(slice) = text.get(row.range.clone()) else {
        return row.range.start;
    };
    for (index, grapheme) in slice.grapheme_indices(true) {
        let grapheme_width = u16::try_from(UnicodeWidthStr::width(grapheme)).unwrap_or(u16::MAX);
        if column < width.saturating_add(grapheme_width) {
            return row.range.start + index;
        }
        width = width.saturating_add(grapheme_width);
    }
    row.range.end
}

#[cfg(test)]
mod tests {
    use tui_core::{Rect, TextNode, TextRegion, WrapMode};
    use tui_render::{Constraint, Direction, Node, Renderer, StackNode};

    use super::*;

    fn frame(text: &'static str, width: u16, height: u16) -> tui_core::Frame {
        let mut node = Node::Text(
            TextNode::plain(text)
                .wrap(WrapMode::Wrap)
                .selectable("body"),
        );
        Renderer::new().render(width, height, &mut node)
    }

    #[test]
    fn drag_copies_soft_wrapped_text_without_extra_newlines() {
        let frame = frame("hello world next", 6, 4);
        let texts = frame.texts();
        let start = texts.point_at(0, 0).unwrap();
        let end = texts.point_at(4, 2).unwrap();
        let mut selection = TextSelection::default();
        selection.start(texts, start);
        selection.extend(texts, end);
        let text = selection.copy(texts).unwrap();
        assert_eq!(text, "hello world next");
    }

    #[test]
    fn hard_breaks_are_kept_between_lines() {
        let frame = frame("ab\ncd", 10, 2);
        let texts = frame.texts();
        let start = texts.point_at(0, 0).unwrap();
        let end = texts.point_at(2, 1).unwrap();
        let mut selection = TextSelection::default();
        selection.start(texts, start);
        selection.extend(texts, end);
        assert_eq!(selection.copy(texts).unwrap(), "ab\ncd");
    }

    #[test]
    fn double_click_uses_a_word_and_a_cjk_script_run() {
        let frame = frame("foo 你好bar", 20, 1);
        let texts = frame.texts();
        let mut selection = TextSelection::default();
        let point = texts.point_at(6, 0).unwrap();
        let (lo, hi) = selection.word_span(texts, &point).unwrap();
        selection.start_span(texts, lo, hi, SelectionMode::Word);
        assert_eq!(selection.copy(texts).unwrap(), "你好");

        let point = texts.point_at(0, 0).unwrap();
        let (lo, hi) = selection.word_span(texts, &point).unwrap();
        selection.start_span(texts, lo, hi, SelectionMode::Word);
        assert_eq!(selection.copy(texts).unwrap(), "foo");
    }

    #[test]
    fn double_click_keeps_a_domain_whole() {
        let frame = frame("see example.com now", 30, 1);
        let texts = frame.texts();
        let mut selection = TextSelection::default();
        let point = texts.point_at(6, 0).unwrap();
        let (lo, hi) = selection.word_span(texts, &point).unwrap();
        selection.start_span(texts, lo, hi, SelectionMode::Word);
        assert_eq!(selection.copy(texts).unwrap(), "example.com");
    }

    #[test]
    fn triple_click_selects_the_whole_hard_line_across_soft_rows() {
        let frame = frame("one two three\nfour", 7, 4);
        let texts = frame.texts();
        let point = texts.point_at(0, 1).unwrap();
        let mut selection = TextSelection::default();
        let (lo, hi) = selection.line_span(texts, &point).unwrap();
        selection.start_span(texts, lo, hi, SelectionMode::Line);
        assert_eq!(selection.copy(texts).unwrap(), "one two three");
    }

    #[test]
    fn a_settled_selection_stays_active_until_it_is_copied() {
        let frame = frame("hello", 10, 1);
        let texts = frame.texts();
        let mut selection = TextSelection::default();
        selection.start(texts, texts.point_at(0, 0).unwrap());
        selection.extend(texts, texts.point_at(5, 0).unwrap());
        selection.settle();
        assert!(selection.is_active());
        assert!(!selection.is_dragging());
        assert_eq!(selection.spans(texts).len(), 1);
        assert_eq!(selection.copy(texts).unwrap(), "hello");
        assert!(!selection.is_active(), "复制后选区收起");
    }

    #[test]
    fn replaced_content_refuses_the_copy_and_clears() {
        let old = frame("hello", 10, 1);
        let new = frame("WORLD", 10, 1);
        let mut selection = TextSelection::default();
        selection.start(old.texts(), old.texts().point_at(0, 0).unwrap());
        selection.extend(old.texts(), old.texts().point_at(5, 0).unwrap());
        selection.settle();
        assert_eq!(selection.copy(new.texts()), Err(CopyFailure::Changed));
        assert!(!selection.is_active());
    }

    #[test]
    fn shift_click_keeps_observed_regions_after_a_scroll() {
        let first = lines_frame(0, 4);
        let second = lines_frame(3, 4);
        let anchor = first.texts().point_at(0, 0).unwrap();
        let mut selection = TextSelection::default();
        selection.start(first.texts(), anchor.clone());
        selection.extend(first.texts(), first.texts().point_at(6, 3).unwrap());

        let focus = second.texts().point_at(6, 2).unwrap();
        selection.start_from(second.texts(), anchor, focus);
        assert_eq!(
            selection.copy(second.texts()).unwrap(),
            "line 0\nline 1\nline 2\nline 3\nline 4\nline 5"
        );
    }

    #[test]
    fn focus_crosses_region_boundaries_with_the_right_id() {
        let first = lines_frame(0, 2);
        let second = lines_frame(0, 2);
        let mut selection = TextSelection::default();
        selection.start(second.texts(), second.texts().point_at(0, 1).unwrap());
        selection.move_focus(second.texts(), FocusMove::Left);
        let focus = selection.focus().unwrap();
        assert_eq!(focus.region, "line-0");
        assert_eq!(focus.offset, 6);

        selection.start(first.texts(), first.texts().point_at(6, 0).unwrap());
        selection.move_focus(first.texts(), FocusMove::Right);
        let focus = selection.focus().unwrap();
        assert_eq!(focus.region, "line-1");
        assert_eq!(focus.offset, 0);
    }

    #[test]
    fn truncated_words_stop_at_the_visible_row() {
        let mut node = Node::Text(
            TextNode::plain("abcdefgh")
                .wrap(WrapMode::Truncate)
                .selectable("body"),
        );
        let frame = Renderer::new().render(4, 1, &mut node);
        let texts = frame.texts();
        let point = texts.point_at(0, 0).unwrap();
        let mut selection = TextSelection::default();
        let (lo, hi) = selection.word_span(texts, &point).unwrap();
        selection.start_span(texts, lo, hi, SelectionMode::Word);
        assert_eq!(selection.copy(texts).unwrap(), "abc");
    }

    #[test]
    fn keyboard_extension_shrinks_from_the_word_edge() {
        let frame = frame("foo bar", 20, 1);
        let texts = frame.texts();
        let mut selection = TextSelection::default();
        let point = texts.point_at(0, 0).unwrap();
        let (lo, hi) = selection.word_span(texts, &point).unwrap();
        selection.start_span(texts, lo, hi, SelectionMode::Word);
        selection.move_focus(texts, FocusMove::Left);
        assert_eq!(selection.copy(texts).unwrap(), "fo");
    }

    fn lines_frame(start: usize, count: usize) -> tui_core::Frame {
        let mut stack = StackNode::new(Direction::Vertical);
        for index in start..start + count {
            stack = stack.child(
                Constraint::Length(1),
                Node::Text(
                    TextNode::plain(format!("line {index}"))
                        .wrap(WrapMode::NoWrap)
                        .selectable_in("lines", format!("line-{index}"), index as u32),
                ),
            );
        }
        let mut root = Node::Stack(stack);
        Renderer::new().render(20, count as u16, &mut root)
    }

    #[test]
    fn selection_keeps_observed_rows_when_the_view_scrolls() {
        let first = lines_frame(0, 4);
        let second = lines_frame(3, 4);
        let mut selection = TextSelection::default();
        let anchor = first.texts().point_at(0, 0).unwrap();
        selection.start(first.texts(), anchor);

        let focus = second.texts().point_at(6, 2).unwrap();
        selection.extend(second.texts(), focus);
        assert_eq!(
            selection.copy(second.texts()).unwrap(),
            "line 0\nline 1\nline 2\nline 3\nline 4\nline 5"
        );
    }

    #[test]
    fn highlight_spans_follow_wide_glyph_cells() {
        let frame = frame("a你b", 10, 1);
        let mut selection = TextSelection::default();
        let start = frame.texts().point_at(1, 0).unwrap();
        let end = frame.texts().point_at(3, 0).unwrap();
        selection.start(frame.texts(), start);
        selection.extend(frame.texts(), end);
        let spans = selection.spans(frame.texts());
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].rect, Rect::new(1, 0, 2, 1));
    }

    #[test]
    fn a_selection_copies_from_the_cache_after_the_view_scrolls_away() {
        let first = lines_frame(0, 4);
        let later = lines_frame(6, 4);
        let mut selection = TextSelection::default();
        let anchor = first.texts().point_at(0, 0).unwrap();
        let focus = first.texts().point_at(6, 2).unwrap();
        selection.start(first.texts(), anchor);
        selection.extend(first.texts(), focus);
        selection.settle();
        assert_eq!(
            selection.copy(later.texts()).unwrap(),
            "line 0\nline 1\nline 2"
        );
    }

    /// `head` always fits; `tail` alone exceeds the row budget, so it is never
    /// cached.
    fn over_budget_frame() -> TextMap {
        let rows = CACHE_MAX_ROWS + 1;
        let mut texts = TextMap::default();
        texts.push(TextRegion {
            id: "head".to_owned(),
            surface: Arc::from("body"),
            z: 0,
            flow: 0,
            rect: Rect::new(0, 0, 4, 1),
            text: Arc::from("head"),
            rows: vec![TextRow {
                y: 0,
                x: 0,
                width: 4,
                range: 0..4,
                break_after: TextBreak::Hard,
                ellipsis: false,
            }],
            atoms: Vec::new(),
        });
        texts.push(TextRegion {
            id: "tail".to_owned(),
            surface: Arc::from("body"),
            z: 0,
            flow: 1,
            rect: Rect::new(0, 1, 1, 1),
            text: Arc::from("x".repeat(rows)),
            rows: (0..rows)
                .map(|index| TextRow {
                    y: 0,
                    x: 0,
                    width: 1,
                    range: index..index + 1,
                    break_after: TextBreak::Soft,
                    ellipsis: false,
                })
                .collect(),
            atoms: Vec::new(),
        });
        texts
    }

    #[test]
    fn a_selection_spanning_uncached_rows_is_refused_instead_of_shortened() {
        let texts = over_budget_frame();
        let mut selection = TextSelection::default();
        selection.start(
            &texts,
            TextPoint {
                region: "head".to_owned(),
                offset: 0,
            },
        );
        selection.extend(
            &texts,
            TextPoint {
                region: "tail".to_owned(),
                offset: 8,
            },
        );
        assert_eq!(selection.copy(&texts), Err(CopyFailure::Unavailable));
    }

    #[test]
    fn a_selection_below_uncached_rows_still_copies() {
        let texts = over_budget_frame();
        let mut selection = TextSelection::default();
        selection.start(
            &texts,
            TextPoint {
                region: "head".to_owned(),
                offset: 0,
            },
        );
        selection.extend(
            &texts,
            TextPoint {
                region: "head".to_owned(),
                offset: 4,
            },
        );
        assert_eq!(selection.copy(&texts).as_deref(), Ok("head"));
    }

    #[test]
    fn a_selection_touching_an_atom_expands_to_the_whole_atom() {
        let text = "@skill:review hi";
        let chip = "@skill:review".len();
        let mut texts = TextMap::default();
        texts.push(TextRegion {
            id: "t".to_owned(),
            surface: Arc::from("body"),
            z: 0,
            flow: 0,
            rect: Rect::new(0, 0, 20, 1),
            text: Arc::from(text),
            rows: vec![TextRow {
                y: 0,
                x: 0,
                width: text.len() as u16,
                range: 0..text.len(),
                break_after: TextBreak::Hard,
                ellipsis: false,
            }],
            atoms: std::iter::once(0..chip).collect(),
        });
        let mut selection = TextSelection::default();
        selection.start(
            &texts,
            TextPoint {
                region: "t".to_owned(),
                offset: 4,
            },
        );
        selection.extend(
            &texts,
            TextPoint {
                region: "t".to_owned(),
                offset: 9,
            },
        );
        selection.settle();
        assert_eq!(selection.copy(&texts).unwrap(), "@skill:review");

        let mut selection = TextSelection::default();
        selection.start(
            &texts,
            TextPoint {
                region: "t".to_owned(),
                offset: chip + 1,
            },
        );
        selection.extend(
            &texts,
            TextPoint {
                region: "t".to_owned(),
                offset: text.len(),
            },
        );
        selection.settle();
        assert_eq!(selection.copy(&texts).unwrap(), "hi");
    }

    /// A body block followed by the input card, like the chat screen.
    fn stacked_surfaces() -> tui_core::Frame {
        let mut stack = StackNode::new(Direction::Vertical);
        stack = stack.child(
            Constraint::Length(2),
            Node::Text(
                TextNode::plain("alpha\nbeta")
                    .wrap(WrapMode::NoWrap)
                    .selectable_in("transcript", "transcript", 0),
            ),
        );
        stack = stack.child(
            Constraint::Length(1),
            Node::Text(TextNode::plain("❯ 输入消息").selectable("draft")),
        );
        let mut root = Node::Stack(stack);
        Renderer::new().render(20, 3, &mut root)
    }

    #[test]
    fn a_drag_cannot_leave_the_surface_it_started_in() {
        let frame = stacked_surfaces();
        let texts = frame.texts();
        let mut selection = TextSelection::default();
        selection.start(texts, texts.point_at(0, 0).unwrap());
        selection.extend(texts, texts.point_at(9, 1).unwrap());

        let draft = texts.point_at(2, 2).unwrap();
        assert_eq!(
            texts.region(&draft.region).unwrap().surface.as_ref(),
            "draft"
        );
        selection.extend(texts, draft);

        assert_eq!(selection.surface(), Some("transcript"));
        assert!(
            selection.spans(texts).iter().all(|span| span.rect.y < 2),
            "the input card stays unselected"
        );
        assert_eq!(selection.copy(texts).unwrap(), "alpha\nbeta");
    }

    #[test]
    fn highlights_follow_the_current_frame_and_drop_scrolled_out_rows() {
        let first = lines_frame(0, 4);
        let mut selection = TextSelection::default();
        selection.start(first.texts(), first.texts().point_at(0, 0).unwrap());
        selection.extend(first.texts(), first.texts().point_at(6, 2).unwrap());
        assert_eq!(selection.spans(first.texts()).len(), 3);

        // Scrolled by two rows: lines 2 and 3 now sit at y = 0 and y = 1.
        let scrolled = lines_frame(2, 4);
        assert_eq!(
            selection
                .spans(scrolled.texts())
                .iter()
                .map(|span| span.rect)
                .collect::<Vec<_>>(),
            vec![Rect::new(0, 0, 6, 1)]
        );
        // Scrolled-out rows are still part of the copy.
        assert_eq!(
            selection.copy(scrolled.texts()).unwrap(),
            "line 0\nline 1\nline 2"
        );
    }
}
