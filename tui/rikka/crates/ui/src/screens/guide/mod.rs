//! 引导屏：空屏，只作为启动选择器的宿主
//!
//! 屏上不画任何内容；启动组选择与确认都由屏幕级浮层承担，`Esc` 与多余键
//! 在这里不起作用，`Ctrl+C` 走视图通用的关屏兜底（最后一列直接退出）

use tui_render::{BlockNode, CursorShape, Node, Rect, TextCache};

use crate::Outcome;
use crate::layout::content_rect;
use crate::view::{Cx, Surface, View};

#[derive(Default)]
pub(crate) struct GuideView;

impl View for GuideView {
    fn handle(&mut self, _cx: &Cx<'_>, _msg: &crate::Effect, _cache: &mut TextCache) -> Outcome {
        Outcome::default()
    }

    fn render(&mut self, cx: &Cx<'_>, area: Rect, _cache: &mut TextCache) -> Surface {
        let content = content_rect(area.width, area.height);
        Surface {
            root: Node::Block(BlockNode::new().style(cx.theme.surface())),
            content: content.offset(area.x, 0),
            input: content.offset(area.x, 0),
            status: false,
            host: None,
            slots: Vec::new(),
            caret: None,
            cursor: CursorShape::Bar,
            popup_caret: false,
            suppress_caret: false,
            notify_rows: content.height.saturating_sub(1),
        }
    }
}
