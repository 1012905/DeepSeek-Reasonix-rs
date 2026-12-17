//! 可选区：绘制时登记每行几何，输入层据此做选区与取词

use std::ops::Range;
use std::sync::Arc;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::geometry::Rect;
use crate::text::floor_boundary;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextBreak {
    /// The break came from word-wrap; joining the rows copies no separator.
    Soft,
    /// The row ends a logical line; joining the rows keeps `\n`.
    Hard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRow {
    pub y: u16,
    /// Full row start, even when the painter clip hides its left part.
    pub x: u16,
    pub width: u16,
    pub range: Range<usize>,
    pub break_after: TextBreak,
    pub ellipsis: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRegion {
    pub id: String,
    /// Selection surface the region belongs to. A drag only spans regions of
    /// the surface it started in.
    pub surface: Arc<str>,
    pub z: u16,
    /// Order within the surface; selection order follows it.
    pub flow: u32,
    pub rect: Rect,
    pub text: Arc<str>,
    pub rows: Vec<TextRow>,
    /// 不拆分区间（清洗后文本的字节区间）：选区碰到整段扩到整枚
    pub atoms: Vec<Range<usize>>,
}

impl TextRegion {
    /// 区间在本 region 内的可见矩形：按行切开、按显示宽度换算列
    ///
    /// 正文选区与草稿选区共用这一份几何，两者的差别只剩区间来源
    pub fn spans_for(&self, range: Range<usize>) -> Vec<HighlightSpan> {
        let mut spans = Vec::new();
        for row in &self.rows {
            let start = range.start.max(row.range.start);
            let end = range.end.min(row.range.end);
            if end <= start {
                continue;
            }
            let start = floor_boundary(&self.text, start);
            let end = floor_boundary(&self.text, end);
            if end <= start {
                continue;
            }
            let (Some(before), Some(slice)) = (
                self.text.get(row.range.start..start),
                self.text.get(start..end),
            ) else {
                continue;
            };
            let before = u16::try_from(UnicodeWidthStr::width(before)).unwrap_or(u16::MAX);
            let width = u16::try_from(UnicodeWidthStr::width(slice)).unwrap_or(u16::MAX);
            let rect =
                Rect::new(row.x.saturating_add(before), row.y, width, 1).intersect(self.rect);
            if !rect.is_empty() {
                spans.push(HighlightSpan { rect, z: self.z });
            }
        }
        spans
    }
}

#[derive(Debug, Clone, Default)]
pub struct TextMap {
    regions: Vec<TextRegion>,
}

impl TextMap {
    pub fn push(&mut self, region: TextRegion) {
        debug_assert!(
            !self.regions.iter().any(|existing| existing.id == region.id),
            "duplicate selectable id `{}`",
            region.id
        );
        self.regions.push(region);
    }

    pub fn regions(&self) -> &[TextRegion] {
        &self.regions
    }

    pub fn region(&self, id: &str) -> Option<&TextRegion> {
        self.regions.iter().find(|region| region.id == id)
    }

    /// Topmost selectable region at the point, mapped to a byte offset snapped
    /// to a grapheme boundary.
    pub fn point_at(&self, x: u16, y: u16) -> Option<TextPoint> {
        let region = self
            .regions
            .iter()
            .filter(|region| region.rect.contains(x, y))
            .max_by_key(|region| (region.z, region.flow))?;
        point_in_region(region, x, y)
    }

    /// Same as [`TextMap::point_at`] but only considers one selection surface,
    /// so a drag cannot continue into another widget's text.
    pub fn point_at_surface(&self, x: u16, y: u16, surface: &str) -> Option<TextPoint> {
        let region = self
            .regions
            .iter()
            .filter(|region| region.surface.as_ref() == surface && region.rect.contains(x, y))
            .max_by_key(|region| (region.z, region.flow))?;
        point_in_region(region, x, y)
    }

    /// 选区表面**有可选文字**范围的包围盒：贴边拖选按它判视口
    ///
    /// 只算带文字的 region：媒体行不登记，空白行是空文本，两者都按「这里没有
    /// 可选文字」算，指针越过它们就贴边
    pub fn surface_bounds(&self, surface: &str) -> Option<Rect> {
        let mut bounds: Option<Rect> = None;
        for region in &self.regions {
            if region.surface.as_ref() != surface || region.text.is_empty() {
                continue;
            }
            bounds = Some(match bounds {
                None => region.rect,
                Some(bounds) => {
                    let x = bounds.x.min(region.rect.x);
                    let y = bounds.y.min(region.rect.y);
                    let right = bounds.right().max(region.rect.right());
                    let bottom = bounds.bottom().max(region.rect.bottom());
                    Rect::new(x, y, right.saturating_sub(x), bottom.saturating_sub(y))
                }
            });
        }
        bounds
    }

    /// Screen cell for a caret sitting at `point`. Offsets past the last visible
    /// region cell clamp to the region's right edge.
    pub fn cell_for_offset(&self, point: &TextPoint) -> Option<Rect> {
        let region = self.region(&point.region)?;
        let row = region
            .rows
            .iter()
            .find(|row| row.range.start <= point.offset && point.offset <= row.range.end)?;
        let offset = point.offset.clamp(row.range.start, row.range.end);
        let slice = region.text.get(row.range.start..offset)?;
        let column = u16::try_from(UnicodeWidthStr::width(slice)).unwrap_or(u16::MAX);
        let right = region.rect.right().saturating_sub(1);
        let x = row.x.saturating_add(column).min(right).max(region.rect.x);
        Some(Rect::new(x, row.y, 1, 1))
    }

    pub fn len(&self) -> usize {
        self.regions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }
}

fn point_in_region(region: &TextRegion, x: u16, y: u16) -> Option<TextPoint> {
    let row = region.rows.iter().find(|row| row.y == y)?;
    Some(TextPoint {
        region: region.id.clone(),
        offset: row_offset(row, region.text.as_ref(), x),
    })
}

fn row_offset(row: &TextRow, text: &str, x: u16) -> usize {
    if x <= row.x {
        return row.range.start;
    }
    let Some(slice) = text.get(row.range.clone()) else {
        return row.range.end;
    };
    let target = x.saturating_sub(row.x);
    let mut width = 0u16;
    for (index, grapheme) in slice.grapheme_indices(true) {
        let grapheme_width = u16::try_from(UnicodeWidthStr::width(grapheme)).unwrap_or(u16::MAX);
        let next = width.saturating_add(grapheme_width);
        if target < next {
            let after_half =
                grapheme_width > 1 && target >= width.saturating_add(grapheme_width / 2);
            let delta = if after_half { grapheme.len() } else { 0 };
            return row.range.start.saturating_add(index).saturating_add(delta);
        }
        width = next;
    }
    row.range.end
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighlightSpan {
    pub rect: Rect,
    /// Layer the text was painted on. Opaque surfaces above it hide the span.
    pub z: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPoint {
    pub region: String,
    pub offset: usize,
}

/// 字节区间→显示宽度；越界区间按 0 算
pub(crate) fn range_width(text: &str, range: Range<usize>) -> u16 {
    let Some(slice) = text.get(range) else {
        return 0;
    };
    u16::try_from(UnicodeWidthStr::width(slice)).unwrap_or(u16::MAX)
}
