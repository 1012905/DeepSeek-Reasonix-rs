//! Block, border, padding and title painting.

use crate::layout::border_insets;
use crate::tree::BlockNode;
use crate::widget::paint_node;
use crate::{Padding, Painter, Rect};

pub(crate) fn paint(block: &mut BlockNode<'_>, rect: Rect, painter: &mut Painter<'_>) {
    if rect.is_empty() {
        return;
    }
    painter.fill(rect, block.style);

    if let Some(border) = block.border {
        painter.border(rect, border);
        if let Some(title) = block.title.as_ref()
            && rect.width > 4
        {
            let title = title.clone().wrap(crate::WrapMode::Truncate);
            painter.text_node(
                Rect::new(rect.x.saturating_add(2), rect.y, rect.width - 4, 1),
                &title,
            );
        }
    }

    let border_padding = border_insets(block.border);
    let padding = Padding::new(
        block.padding.top.saturating_add(border_padding.top),
        block.padding.right.saturating_add(border_padding.right),
        block.padding.bottom.saturating_add(border_padding.bottom),
        block.padding.left.saturating_add(border_padding.left),
    );
    let inner = rect.shrink(padding);
    if inner.is_empty() {
        return;
    }
    if let Some(child) = block.child.as_mut() {
        painter.with_clip(inner, |painter| paint_node(child, inner, painter));
    }
}
