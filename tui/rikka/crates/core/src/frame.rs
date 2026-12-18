//! 帧与画笔：收集一次绘制的结果（画布、命中区、可选区、图片放置、光标）
//!
//! 这里不含渲染树与布局，绘制步骤由调用方驱动

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::border::Border;
use crate::canvas::Canvas;
use crate::geometry::Rect;
use crate::hit::{CursorIcon, CursorRequest, CursorShape, HitMap, HitRegion};
use crate::image::{
    CellRect, ImageClass, ImagePayload, ImagePlacement, ImageQuality, ImageSurface, PixelRect,
};
use crate::snapshot::Snapshot;
use crate::style::Style;
use crate::text::{Align, TextCache, TextNode, WrapMode, WrappedText};
use crate::textmap::{HighlightSpan, TextBreak, TextMap, TextRegion, TextRow, range_width};

pub struct Frame {
    canvas: Canvas,
    hits: HitMap,
    texts: TextMap,
    images: Vec<ImagePlacement>,
    image_payloads: BTreeMap<String, Arc<ImagePayload>>,
    cursor: Option<(u16, CursorRequest)>,
}

impl Frame {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            canvas: Canvas::new(width, height),
            hits: HitMap::default(),
            texts: TextMap::default(),
            images: Vec::new(),
            image_payloads: BTreeMap::new(),
            cursor: None,
        }
    }

    pub fn canvas(&self) -> &Canvas {
        &self.canvas
    }

    pub fn snapshot(&self) -> Snapshot {
        self.canvas.snapshot()
    }

    pub fn hits(&self) -> &HitMap {
        &self.hits
    }

    pub fn texts(&self) -> &TextMap {
        &self.texts
    }

    /// Layers a selection style over the painted cells. Selection geometry is
    /// owned by the input layer; render only applies it, keeping opaque layers
    /// above the text (toast, confirm) clean.
    pub fn highlight(&mut self, spans: &[HighlightSpan], style: Style) {
        let Self { canvas, hits, .. } = self;
        for span in spans {
            let mut pieces = vec![span.rect];
            for blocker in hits.blockers() {
                if blocker.z <= span.z {
                    continue;
                }
                pieces = pieces
                    .into_iter()
                    .flat_map(|piece| subtract(piece, blocker.rect))
                    .collect();
                if pieces.is_empty() {
                    break;
                }
            }
            for piece in pieces {
                canvas.patch_style(piece, style);
            }
        }
    }

    pub fn images(&self) -> &[ImagePlacement] {
        &self.images
    }

    /// Pixels registered for a payload id. Placeholders and placements without
    /// pixels resolve to `None`.
    pub fn image_payload(&self, id: &str) -> Option<&Arc<ImagePayload>> {
        self.image_payloads.get(id)
    }

    pub fn cursor(&self) -> Option<CursorRequest> {
        self.cursor.map(|(_, request)| request)
    }

    /// Parks the terminal cursor after the frame has been painted. Editors use
    /// this for the caret cell that the IME renders composition into.
    pub fn set_cursor(&mut self, x: u16, y: u16, shape: CursorShape) {
        if x >= self.canvas.width() || y >= self.canvas.height() {
            return;
        }
        self.cursor = Some((
            0,
            CursorRequest {
                x,
                y,
                visible: true,
                shape,
            },
        ));
    }

    /// 用给定的文本缓存往帧里画一层，返回绘制步骤的结果
    ///
    /// 树、布局与各层裁剪都由调用方决定；帧只负责收集
    pub fn paint<R>(
        &mut self,
        cache: &mut TextCache,
        paint: impl FnOnce(&mut Painter<'_>) -> R,
    ) -> R {
        let width = self.canvas.width();
        let height = self.canvas.height();
        let Self {
            canvas,
            hits,
            texts,
            images,
            image_payloads,
            cursor,
        } = self;
        let mut painter = Painter {
            canvas,
            hits,
            texts,
            images,
            image_payloads,
            cursor,
            cache,
            clip: Rect::new(0, 0, width, height),
            z: 0,
            top_z: 0,
            translate_y: 0,
        };
        paint(&mut painter)
    }
}

pub struct Painter<'a> {
    canvas: &'a mut Canvas,
    hits: &'a mut HitMap,
    texts: &'a mut TextMap,
    images: &'a mut Vec<ImagePlacement>,
    image_payloads: &'a mut BTreeMap<String, Arc<ImagePayload>>,
    cursor: &'a mut Option<(u16, CursorRequest)>,
    cache: &'a mut TextCache,
    clip: Rect,
    z: u16,
    top_z: u16,
    translate_y: i32,
}

impl<'a> Painter<'a> {
    pub const fn clip(&self) -> Rect {
        self.clip
    }

    /// 本帧画到目前为止到过的最高层；下一层从它上面开始，嵌套层因此不会
    /// 落进别的层已经占用的 z
    pub const fn next_z(&self) -> u16 {
        self.top_z.saturating_add(1)
    }

    /// 本帧的文本测量缓存；测量子节点时把它传下去，避免重复换行
    pub fn cache(&mut self) -> &mut TextCache {
        self.cache
    }

    pub fn put_str(&mut self, x: u16, y: u16, text: &str, style: Style) {
        let Some(screen_y) = self.screen_y(y) else {
            return;
        };
        if x >= self.clip.right() {
            return;
        }
        self.canvas.put_str_in(x, screen_y, text, style, self.clip);
    }

    pub fn fill(&mut self, rect: Rect, style: Style) {
        let Some(screen) = self.screen_rect(rect) else {
            return;
        };
        self.canvas.fill(screen, style);
    }

    /// 只把样式叠到已画的格子上，不动字形：整行下划线这类后置属性用它，
    /// 不会盖掉文字，也不会把已经铺好的底色擦掉
    pub fn patch_style(&mut self, rect: Rect, style: Style) {
        let Some(screen) = self.screen_rect(rect) else {
            return;
        };
        self.canvas.patch_style(screen, style);
    }

    /// 画一圈边框：四角与四边都按 `BorderSet` 的字符落在矩形边上
    pub fn border(&mut self, rect: Rect, border: Border) {
        if rect.width < 2 || rect.height < 2 {
            return;
        }
        let style = border.style;
        let (top_left, top_right, bottom_left, bottom_right) = border.set.corners();
        let horizontal = border.set.horizontal();
        let vertical = border.set.vertical();

        self.put_str(rect.x, rect.y, &top_left.to_string(), style);
        self.put_str(
            rect.right().saturating_sub(1),
            rect.y,
            &top_right.to_string(),
            style,
        );
        self.put_str(
            rect.x,
            rect.bottom().saturating_sub(1),
            &bottom_left.to_string(),
            style,
        );
        self.put_str(
            rect.right().saturating_sub(1),
            rect.bottom().saturating_sub(1),
            &bottom_right.to_string(),
            style,
        );
        for x in rect.x.saturating_add(1)..rect.right().saturating_sub(1) {
            self.put_str(x, rect.y, &horizontal.to_string(), style);
            self.put_str(
                x,
                rect.bottom().saturating_sub(1),
                &horizontal.to_string(),
                style,
            );
        }
        for y in rect.y.saturating_add(1)..rect.bottom().saturating_sub(1) {
            self.put_str(rect.x, y, &vertical.to_string(), style);
            self.put_str(
                rect.right().saturating_sub(1),
                y,
                &vertical.to_string(),
                style,
            );
        }
    }

    pub fn text(&mut self, rect: Rect, text: &str, style: Style, wrap: WrapMode, align: Align) {
        if rect.is_empty() {
            return;
        }
        let wrapped = self.cache.wrap(text, rect.width, wrap);
        self.with_clip(rect, |painter| {
            painter.paint_wrapped(rect, &wrapped, align, style);
        });
    }

    /// 绘制带样式/可选区的文本节点；UI 的行与输入卡共用这一入口
    pub fn text_node(&mut self, rect: Rect, node: &TextNode) {
        if rect.is_empty() {
            return;
        }
        let wrapped = self.cache.wrap_node(node, rect.width);
        self.with_clip(rect, |painter| {
            painter.paint_wrapped_spans(rect, node, &wrapped);
        });
        if let Some(id) = node.selectable.as_deref() {
            self.register_text(id, rect, node, &wrapped);
        }
    }

    fn register_text(&mut self, id: &str, rect: Rect, node: &TextNode, wrapped: &WrappedText) {
        let Some(region_rect) = self.screen_rect(rect) else {
            return;
        };
        let visible_rows = usize::from(rect.height).min(wrapped.rows.len());
        let mut rows = Vec::with_capacity(visible_rows);
        for (index, row) in wrapped.rows.iter().take(visible_rows).enumerate() {
            let Some(y) = self.screen_y(
                rect.y
                    .saturating_add(u16::try_from(index).unwrap_or(u16::MAX)),
            ) else {
                continue;
            };
            let x = rect
                .x
                .saturating_add(align_offset(node.align, rect.width, row.width))
                .saturating_add(row.indent);
            let break_after = if row.ellipsis
                || wrapped.text.as_bytes().get(row.range.end) == Some(&b'\n')
                || row.range.end == wrapped.text.len()
            {
                TextBreak::Hard
            } else {
                TextBreak::Soft
            };
            rows.push(TextRow {
                y,
                x,
                width: row.width,
                range: row.range.clone(),
                break_after,
                ellipsis: row.ellipsis,
            });
        }
        if rows.is_empty() {
            return;
        }
        let surface = node
            .selectable_surface
            .clone()
            .unwrap_or_else(|| Arc::from(id));
        self.texts.push(TextRegion {
            id: id.to_owned(),
            surface,
            z: self.z,
            flow: node.selectable_order.unwrap_or(0),
            rect: region_rect,
            text: std::sync::Arc::clone(&wrapped.text),
            rows,
            atoms: node.atoms().to_vec(),
        });
    }

    fn paint_wrapped(&mut self, rect: Rect, wrapped: &WrappedText, align: Align, style: Style) {
        let rows = usize::from(rect.height).min(wrapped.rows.len());
        for row_index in 0..rows {
            let Some(row) = wrapped.rows.get(row_index) else {
                break;
            };
            let mut x = rect
                .x
                .saturating_add(align_offset(align, rect.width, row.width))
                .saturating_add(row.indent);
            let y = rect
                .y
                .saturating_add(u16::try_from(row_index).unwrap_or(u16::MAX));
            if let Some(text) = wrapped.text.get(row.range.clone()) {
                self.put_str(x, y, text, style);
                x = x.saturating_add(range_width(wrapped.text(), row.range.clone()));
            }
            if row.ellipsis {
                self.put_str(x, y, "…", style);
            }
        }
    }

    fn paint_wrapped_spans(&mut self, rect: Rect, node: &TextNode, wrapped: &WrappedText) {
        let rows = usize::from(rect.height).min(wrapped.rows.len());
        for row_index in 0..rows {
            let Some(row) = wrapped.rows.get(row_index) else {
                break;
            };
            let mut x = rect
                .x
                .saturating_add(align_offset(node.align, rect.width, row.width))
                .saturating_add(row.indent);
            let y = rect
                .y
                .saturating_add(u16::try_from(row_index).unwrap_or(u16::MAX));
            // span 按区间升序拼接：每行从第一个可能相交的段起，走到行尾就停。
            // 整块代码若按 token 拆出上千段，逐行全量遍历会退化成 rows × spans
            let first = node
                .spans
                .partition_point(|span| span.range.end <= row.range.start);
            for span in &node.spans[first..] {
                if span.range.start >= row.range.end {
                    break;
                }
                let start = row.range.start.max(span.range.start);
                let end = row.range.end.min(span.range.end);
                if start >= end {
                    continue;
                }
                let Some(text) = wrapped.text.get(start..end) else {
                    continue;
                };
                let width = range_width(wrapped.text(), start..end);
                let hit_x = x;
                self.put_str(x, y, text, span.style);
                x = x.saturating_add(width);
                // 命中区贴着本段实际绘制的列，同一行上并排的两个按钮各归各的
                if let Some(id) = span.hit.as_deref()
                    && width > 0
                {
                    let region = HitRegion::new(
                        id.to_owned(),
                        Rect::new(hit_x, y, width.min(rect.right().saturating_sub(hit_x)), 1),
                    )
                    .cursor(CursorIcon::Pointer);
                    self.add_hit(region);
                }
            }
            if row.ellipsis {
                let style = node
                    .spans
                    .last()
                    .map_or(Style::default(), |span| span.style);
                self.put_str(x, y, "…", style);
            }
        }
    }

    /// Registers a hit region inside the current layer. The region takes the
    /// painter's z unless it asks for a higher one, so a widget states its
    /// layer once through [`Painter::with_z`].
    pub fn add_hit(&mut self, region: HitRegion) {
        let Some(rect) = self.screen_rect(region.rect) else {
            return;
        };
        let z = region.z.max(self.z);
        self.top_z = self.top_z.max(z);
        self.hits.push(HitRegion { rect, z, ..region });
    }

    /// Makes `rect` opaque to everything in a lower layer, including hit
    /// regions drawn earlier in this one.
    pub fn block(&mut self, rect: Rect) {
        let Some(rect) = self.screen_rect(rect) else {
            return;
        };
        self.hits.block(rect, self.z);
    }

    /// Registers a placeholder image. Placeholders have no payload, so the
    /// terminal paints only runs that resolve pixels.
    pub fn image(&mut self, id: impl Into<String>, rect: Rect) {
        self.place_image(id.into(), None, None, rect);
    }

    /// Registers pixels under the placement's own identity.
    pub fn image_surface(
        &mut self,
        id: impl Into<String>,
        surface: Arc<ImageSurface>,
        class: ImageClass,
        quality: ImageQuality,
        rect: Rect,
    ) {
        let id = id.into();
        let data = ImagePayload {
            surface,
            encoded: None,
            quality,
            class,
        };
        self.place_image(id.clone(), Some(id), Some(data), rect);
    }

    /// Registers pixels shared with other placements: the placement id stays
    /// unique per screen element while the payload id identifies the pixels.
    pub fn image_surface_with_payload(
        &mut self,
        placement: impl Into<String>,
        payload: impl Into<String>,
        surface: Arc<ImageSurface>,
        class: ImageClass,
        quality: ImageQuality,
        rect: Rect,
    ) {
        let data = ImagePayload {
            surface,
            encoded: None,
            quality,
            class,
        };
        self.place_image(placement.into(), Some(payload.into()), Some(data), rect);
    }

    /// Registers a full payload: pixels, optional pre-encoded content and the
    /// quality tier the terminal encoder should use.
    pub fn image_data(
        &mut self,
        placement: impl Into<String>,
        payload: impl Into<String>,
        data: ImagePayload,
        rect: Rect,
    ) {
        self.place_image(placement.into(), Some(payload.into()), Some(data), rect);
    }

    fn place_image(
        &mut self,
        id: String,
        payload: Option<String>,
        data: Option<ImagePayload>,
        rect: Rect,
    ) {
        if rect.is_empty() {
            return;
        }
        let full = CellRect::new(
            i32::from(rect.x),
            i32::from(rect.y).saturating_add(self.translate_y),
            rect.width,
            rect.height,
        );
        let visible = self.visible_cells(full);
        if visible.is_empty() {
            return;
        }
        let source = data.as_ref().map_or(PixelRect::default(), |data| {
            source_rect(&data.surface, full, visible)
        });
        if let (Some(payload), Some(data)) = (payload.as_ref(), data) {
            // 同一 payload 的多次放置共享像素；后写入的必须是同一份载荷
            self.image_payloads.insert(payload.clone(), Arc::new(data));
        }
        self.images.push(ImagePlacement {
            id,
            payload,
            rect: full,
            visible,
            source,
            z: self.z,
        });
    }

    /// 目标矩形与当前裁剪区求交，得到本帧真正可见的格矩形
    fn visible_cells(&self, full: CellRect) -> Rect {
        let left = full.x.max(i32::from(self.clip.x));
        let top = full.y.max(i32::from(self.clip.y));
        let right = full.right().min(i32::from(self.clip.right()));
        let bottom = full.bottom().min(i32::from(self.clip.bottom()));
        if right <= left || bottom <= top {
            return Rect::new(0, 0, 0, 0);
        }
        Rect::new(
            u16::try_from(left).unwrap_or(u16::MAX),
            u16::try_from(top).unwrap_or(u16::MAX),
            u16::try_from(right - left).unwrap_or(u16::MAX),
            u16::try_from(bottom - top).unwrap_or(u16::MAX),
        )
    }

    pub fn request_cursor(&mut self, x: u16, y: u16, shape: CursorShape) {
        let Some(screen_y) = self.screen_y(y) else {
            return;
        };
        if x < self.clip.x || x >= self.clip.right() {
            return;
        }
        let request = CursorRequest {
            x,
            y: screen_y,
            visible: true,
            shape,
        };
        match self.cursor {
            Some((z, _)) if *z > self.z => {}
            _ => *self.cursor = Some((self.z, request)),
        }
    }

    pub fn with_clip<R>(&mut self, rect: Rect, paint: impl FnOnce(&mut Painter<'_>) -> R) -> R {
        let previous = self.clip;
        self.clip = match self.screen_rect(rect) {
            Some(screen) => previous.intersect(screen),
            None => Rect::new(0, 0, 0, 0),
        };
        let result = paint(self);
        self.clip = previous;
        result
    }

    pub fn with_translate<R>(&mut self, dy: i32, paint: impl FnOnce(&mut Painter<'_>) -> R) -> R {
        let previous = self.translate_y;
        self.translate_y = self.translate_y.saturating_add(dy);
        let result = paint(self);
        self.translate_y = previous;
        result
    }

    pub fn with_z<R>(&mut self, z: u16, paint: impl FnOnce(&mut Painter<'_>) -> R) -> R {
        let previous = self.z;
        self.z = z;
        self.top_z = self.top_z.max(z);
        let result = paint(self);
        self.z = previous;
        result
    }

    fn screen_y(&self, y: u16) -> Option<u16> {
        let screen = i32::from(y).saturating_add(self.translate_y);
        if screen < i32::from(self.clip.y) || screen >= i32::from(self.clip.bottom()) {
            return None;
        }
        u16::try_from(screen).ok()
    }

    fn screen_rect(&self, rect: Rect) -> Option<Rect> {
        if rect.is_empty() {
            return None;
        }
        let top = i32::from(rect.y).saturating_add(self.translate_y);
        let bottom = top.saturating_add(i32::from(rect.height));
        let clip_top = top.max(i32::from(self.clip.y));
        let clip_bottom = bottom.min(i32::from(self.clip.bottom()));
        if clip_bottom <= clip_top {
            return None;
        }
        let left = rect.x.max(self.clip.x);
        let right = rect.right().min(self.clip.right());
        if right <= left {
            return None;
        }
        Some(Rect::new(
            left,
            u16::try_from(clip_top).ok()?,
            right.saturating_sub(left),
            u16::try_from(clip_bottom.saturating_sub(clip_top)).ok()?,
        ))
    }
}

/// Splits `rect` around `cut`, keeping the parts that `cut` does not cover.
fn subtract(rect: Rect, cut: Rect) -> Vec<Rect> {
    let overlap = rect.intersect(cut);
    if overlap.is_empty() {
        return vec![rect];
    }
    let (top, bottom) = (rect.y, rect.bottom());
    let (left, right) = (rect.x, rect.right());
    let mut parts = Vec::with_capacity(4);
    if overlap.y > top {
        parts.push(Rect::new(left, top, rect.width, overlap.y - top));
    }
    if overlap.bottom() < bottom {
        parts.push(Rect::new(
            left,
            overlap.bottom(),
            rect.width,
            bottom - overlap.bottom(),
        ));
    }
    if overlap.x > left {
        parts.push(Rect::new(left, overlap.y, overlap.x - left, overlap.height));
    }
    if overlap.right() < right {
        parts.push(Rect::new(
            overlap.right(),
            overlap.y,
            right - overlap.right(),
            overlap.height,
        ));
    }
    parts
}

fn align_offset(align: Align, available: u16, width: u16) -> u16 {
    if width >= available {
        return 0;
    }
    match align {
        Align::Left => 0,
        Align::Center => available.saturating_sub(width) / 2,
        Align::Right => available.saturating_sub(width),
    }
}

/// 可见格矩形映射回载荷像素矩形；负偏移来自滚动视口上方的隐藏部分
///
/// 起点向下取整、终点向上取整，保证边缘附近被裁掉的像素不会被漏掉
fn source_rect(surface: &ImageSurface, full: CellRect, visible: Rect) -> PixelRect {
    if full.is_empty() || surface.width == 0 || surface.height == 0 {
        return PixelRect::default();
    }
    let full_w = u64::from(full.width);
    let full_h = u64::from(full.height);
    let offset_x = i64::from(visible.x) - i64::from(full.x);
    let offset_y = i64::from(visible.y) - i64::from(full.y);
    let start_x = offset_x.max(0) as u64;
    let start_y = offset_y.max(0) as u64;
    let left = start_x * u64::from(surface.width) / full_w;
    let top = start_y * u64::from(surface.height) / full_h;
    let right = ceil_scaled(
        start_x + u64::from(visible.width),
        u64::from(surface.width),
        full_w,
    );
    let bottom = ceil_scaled(
        start_y + u64::from(visible.height),
        u64::from(surface.height),
        full_h,
    );
    PixelRect {
        x: u32::try_from(left).unwrap_or(u32::MAX),
        y: u32::try_from(top).unwrap_or(u32::MAX),
        width: u32::try_from(right.saturating_sub(left)).unwrap_or(u32::MAX),
        height: u32::try_from(bottom.saturating_sub(top)).unwrap_or(u32::MAX),
    }
}

fn ceil_scaled(value: u64, pixels: u64, cells: u64) -> u64 {
    if cells == 0 {
        return 0;
    }
    (value * pixels).div_ceil(cells).min(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hanging_text_paints_continuation_rows_under_the_text() {
        let mut frame = Frame::new(12, 3);
        let node = TextNode::styled("1. alpha beta gamma", Style::default()).hang(3);
        frame.paint(&mut TextCache::new(), |painter| {
            painter.text_node(Rect::new(0, 0, 12, 3), &node);
        });
        let snapshot = frame.snapshot();
        assert_eq!(snapshot.row(0), Some("1. alpha"));
        assert_eq!(snapshot.row(1), Some("   beta"));
        assert_eq!(snapshot.row(2), Some("   gamma"));
    }
}
