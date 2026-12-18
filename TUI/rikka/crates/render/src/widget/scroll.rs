//! Scroll viewport painting.

use crate::layout::measure_node;
use crate::tree::ScrollNode;
use crate::widget::paint_node;
use crate::{Painter, Rect};

pub(crate) fn paint(scroll: &mut ScrollNode<'_>, rect: Rect, painter: &mut Painter<'_>) {
    if rect.is_empty() {
        return;
    }
    let content = measure_node(&scroll.child, rect.width, u16::MAX, painter.cache());
    let content_height = content.height;
    let mut state = scroll.state.get();
    state.clamp(u32::from(content_height), rect.height);
    scroll.state.set(state);
    let offset = state.offset;
    let child_rect = Rect::new(rect.x, rect.y, rect.width, content_height);

    painter.with_clip(rect, |painter| {
        painter.with_translate(-(offset as i32), |painter| {
            paint_node(&mut scroll.child, child_rect, painter);
        });
    });
}
