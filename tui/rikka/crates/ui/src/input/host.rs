//! 多行输入位的宿主状态：卡内滚动、贴边拖选与视觉行移动
//!
//! 组件本体是 `rikka_tui::field::FieldSpec`；这里只收每帧几何与两态窗口的
//! 宿主状态。对话草稿与落地页草稿共用同一份，滚轮、拖拽与上下移动才不会
//! 各屏各写一套

use tui_input::{DragEdge, Point};
use tui_render::{Rect, TextCache, WrapMode, WrappedText};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use rikka_tui::editor::Editor;
use rikka_tui::field::{FieldScroll, FieldSpec};

/// 贴边拖选每推进一行的间隔；比终端重绘慢，滚起来才不晃。输入卡与正文共用
pub(crate) const DRAG_TICK_MS: u64 = 50;

#[derive(Debug)]
pub(crate) struct FieldHost {
    /// 卡内滚动窗口：跟随 caret，滚轮拉走后停在原处
    pub(crate) scroll: FieldScroll,
    /// 输入卡这一帧的整帧矩形：滚轮按它判归属
    pub(crate) rect: Rect,
    /// 卡内总行数（含上下边框）：贴边推进按它算可见正文
    pub(crate) rows: u16,
    /// 卡内文本宽度：滚轮与视觉行移动都按它量软换行
    inner_width: u16,
    /// 上下移动记住的显示列；编辑或横向移动后作废
    column: Option<u16>,
    /// 拖选贴边方向；`Some` 时每轮都要补帧推进
    pub(crate) drag: Option<DragEdge>,
    last_drag_ms: Option<u64>,
}

impl Default for FieldHost {
    fn default() -> Self {
        Self::new()
    }
}

impl FieldHost {
    pub(crate) fn new() -> Self {
        Self {
            scroll: FieldScroll::new(),
            rect: Rect::new(0, 0, 0, 0),
            rows: 0,
            inner_width: 1,
            column: None,
            drag: None,
            last_drag_ms: None,
        }
    }

    /// 渲染后记下这一帧的几何：滚轮归属、可见行数与软换行都按它算
    pub(crate) fn record(&mut self, rect: Rect, rows: u16, inner_width: u16) {
        self.rect = rect;
        self.rows = rows;
        self.inner_width = inner_width.max(1);
    }

    /// 卡内可见的正文行数；上下边框不占正文
    fn visible(&self) -> usize {
        usize::from(self.rows.saturating_sub(2)).max(1)
    }

    /// 编辑器动过：窗口重新跟住光标，记住的显示列作废
    pub(crate) fn touch(&mut self) {
        self.scroll.follow();
        self.column = None;
    }

    /// 上下移动一视觉行，返回新的编辑器字节偏移；首/末行外返回 `None`
    pub(crate) fn visual_move(
        &mut self,
        spec: &FieldSpec<'_>,
        editor: &Editor,
        up: bool,
        cache: &mut TextCache,
    ) -> Option<usize> {
        let text = spec.display(editor);
        let wrapped = cache.wrap(&text, self.inner_width, WrapMode::Wrap);
        let caret = spec.caret_offset(editor);
        let (shown, column) = visual_target(&wrapped, caret, self.column, up)?;
        self.column = Some(column);
        Some(spec.editor_offset(shown))
    }

    /// 滚轮落在输入卡上：`Some` 表示卡接管，值为窗口是否真的移动
    pub(crate) fn scroll_input(
        &mut self,
        point: Point,
        lines: i32,
        spec: &FieldSpec<'_>,
        editor: &Editor,
        cache: &mut TextCache,
    ) -> Option<bool> {
        if self.rect.width == 0 || !self.rect.contains(point.x, point.y) {
            return None;
        }
        let text = spec.display(editor);
        let rows = usize::from(cache.wrap(&text, self.inner_width, WrapMode::Wrap).height());
        Some(self.scroll.scroll_by(lines, rows, self.visible()))
    }

    /// 编辑区拖选贴边：只记方向，逐帧推进交给 [`FieldHost::advance`]
    pub(crate) fn handle_drag(&mut self, region: &str, own: &str, edge: Option<DragEdge>) -> bool {
        if region != own {
            return false;
        }
        if edge.is_some() && self.drag.is_none() {
            // 拖选第一次贴边立刻推进一行，不用等满一个间隔
            self.last_drag_ms = None;
        }
        self.drag = edge;
        true
    }

    /// 贴边拖选每 `DRAG_TICK_MS` 推进一行，并把选区扩到新露出来的那一行
    pub(crate) fn advance(
        &mut self,
        now_ms: u64,
        spec: &FieldSpec<'_>,
        editor: &mut Editor,
        cache: &mut TextCache,
    ) {
        let Some(edge) = self.drag else {
            return;
        };
        let due = self
            .last_drag_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= DRAG_TICK_MS);
        if !due {
            return;
        }
        self.last_drag_ms = Some(now_ms);
        spec.drag(
            editor,
            self.inner_width,
            self.visible(),
            &mut self.scroll,
            edge,
            cache,
        );
        // 落点由拖动给出，记住的显示列不再代表用户想要的列
        self.column = None;
    }
}

/// 上下移动跨视觉行：返回新字节偏移与需要记住的显示列
/// 目标行不存在时返回 `None`，调用方据此决定边界行为
fn visual_target(
    wrapped: &WrappedText,
    caret: usize,
    preferred: Option<u16>,
    up: bool,
) -> Option<(usize, u16)> {
    let row = wrapped.row_at(caret);
    let range = wrapped.row_range(row)?;
    let within = caret.clamp(range.start, range.end);
    let column = preferred.unwrap_or_else(|| display_column(&wrapped.text()[range.start..within]));
    let target = if up {
        row.checked_sub(1)?
    } else {
        row.checked_add(1)?
    };
    let target_range = wrapped.row_range(target)?;
    let offset = target_range.start + column_offset(&wrapped.text()[target_range.clone()], column);
    Some((offset, column))
}

fn display_column(text: &str) -> u16 {
    u16::try_from(UnicodeWidthStr::width(text)).unwrap_or(u16::MAX)
}

fn column_offset(text: &str, column: u16) -> usize {
    let mut width = 0u16;
    for (index, grapheme) in text.grapheme_indices(true) {
        let next = width.saturating_add(display_column(grapheme));
        if next > column {
            return index;
        }
        width = next;
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_movement_follows_wrapped_rows() {
        let mut cache = TextCache::new();
        let wrapped = cache.wrap("abcdefghij", 4, WrapMode::Wrap);
        assert_eq!(wrapped.row_range(0), Some(0..4));
        assert_eq!(wrapped.row_range(1), Some(4..8));
        assert_eq!(wrapped.row_range(2), Some(8..10));
        assert_eq!(visual_target(&wrapped, 10, None, true), Some((6, 2)));
        assert_eq!(visual_target(&wrapped, 8, None, true), Some((4, 0)));
        assert_eq!(visual_target(&wrapped, 4, Some(10), false), Some((10, 10)));
        assert_eq!(visual_target(&wrapped, 0, None, true), None);
        assert_eq!(visual_target(&wrapped, 10, None, false), None);
    }
}
