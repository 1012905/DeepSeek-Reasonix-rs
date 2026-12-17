//! 滚动与光标：正文、草稿窗口、贴边拖选与选区列的记忆
//!
//! 全部落在对话视图自己的状态上；需要测量行高时用宿主传进来的文本缓存。
//! 草稿卡的卡内滚动与贴边推进在 `FieldHost` 里，和落地页草稿共用一份

use std::sync::Arc;

use tui_input::{DragEdge, Point};
use tui_render::{TextCache, VirtualPosition};

use crate::input::DRAG_TICK_MS;
use crate::screens::chat::{ChatView, draft_field};
use rikka_tui::editor::Editor;

impl ChatView {
    /// 按输入卡的视觉行上下移动；首/末视觉行返回 `None`，由调用方转入历史召回
    pub(crate) fn visual_move(&mut self, up: bool, cache: &mut TextCache) -> Option<usize> {
        if self.draft.is_empty() {
            return None;
        }
        let spec = draft_field(&self.draft_region, &self.draft);
        self.field.visual_move(&spec, &self.draft, up, cache)
    }

    pub(crate) fn edit_draft(&mut self, edit: impl FnOnce(&mut Editor)) {
        edit(&mut self.draft);
        // 打字、召回与清空都把窗口拉回光标：滚轮拉走的窗口到此为止
        self.field.touch();
    }

    /// 滚轮按指针归属：落在输入卡或请求面板上就只给它们，指针不在才滚正文
    pub(crate) fn handle_scroll(&mut self, point: Point, lines: i32, cache: &mut TextCache) {
        if let Some(panel) = &self.panel {
            // 面板接管自己的矩形；P2 只吃掉滚动，不滚选项窗
            if !panel.rect.contains(point.x, point.y) {
                self.scroll_by(lines, cache);
            }
            return;
        }
        let spec = draft_field(&self.draft_region, &self.draft);
        // 卡接管了滚轮就不再滚正文：贴顶或贴底时窗口不动，滚轮也停在卡里
        if self
            .field
            .scroll_input(point, lines, &spec, &self.draft, cache)
            .is_some()
        {
            return;
        }
        self.scroll_by(lines, cache);
    }

    /// 编辑区拖选贴边：只记方向，逐帧推进交给渲染时的 `FieldHost::advance`
    pub(crate) fn handle_drag(&mut self, region: &str, edge: Option<DragEdge>) {
        self.field
            .handle_drag(region, self.draft_region.as_str(), edge);
    }

    /// 正文拖选贴边：只记方向，逐帧推进交给渲染时的 `advance_transcript_drag`
    pub(crate) fn handle_transcript_drag(&mut self, surface: &str, edge: Option<DragEdge>) {
        // 别的 surface 的贴边不归正文管：请求面板、草稿卡各有自己的宿主
        if surface != self.transcript_surface() || self.transcript_drag == edge {
            return;
        }
        // 第一次贴边（或换了方向）立刻推进一行，不用等满一个间隔
        if edge.is_some() {
            self.last_drag_ms = None;
        }
        self.transcript_drag = edge;
    }

    /// 正文拖选贴边每 `DRAG_TICK_MS` 推进一行；端点在下一帧由输入层钉住
    pub(crate) fn advance_transcript_drag(
        &mut self,
        now_ms: u64,
        viewport: u16,
        width: u16,
        cache: &mut TextCache,
    ) {
        let Some(edge) = self.transcript_drag else {
            return;
        };
        let due = self
            .last_drag_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= DRAG_TICK_MS);
        if !due {
            return;
        }
        self.last_drag_ms = Some(now_ms);
        let rows = Arc::clone(&self.rows);
        self.virtual_state.borrow_mut().scroll_lines(
            match edge {
                DragEdge::Up => -1,
                DragEdge::Down => 1,
            },
            rows.as_ref(),
            width,
            viewport,
            cache,
        );
    }

    pub(crate) fn scroll_by(&mut self, delta: i32, cache: &mut TextCache) {
        let rows = Arc::clone(&self.rows);
        self.virtual_state.borrow_mut().scroll_lines(
            delta,
            rows.as_ref(),
            self.last_transcript_width,
            self.last_viewport,
            cache,
        );
    }

    pub(crate) fn scroll_to(&mut self, position: VirtualPosition) {
        self.virtual_state.borrow_mut().position = position;
    }
}
