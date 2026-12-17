//! List painting with a simple row offset.

use crate::tree::{LIST_MARKER_WIDTH, ListNode, max_offset};
use crate::{Painter, Rect, Style};

const MARKER: &str = "› ";

pub(crate) fn paint(list: &mut ListNode, rect: Rect, painter: &mut Painter<'_>) {
    if rect.is_empty() || list.items.is_empty() {
        return;
    }
    let text_width = list.text_width(rect.width);
    let heights: Vec<u16> = list
        .items
        .iter()
        .map(|item| {
            painter
                .cache()
                .wrap_node(&item.text, text_width)
                .height()
                .max(1)
        })
        .collect();
    let total = heights
        .iter()
        .copied()
        .fold(0u32, |sum, height| sum.saturating_add(u32::from(height)));
    let offset = list.scroll.min(max_offset(total, rect.height));

    painter.with_clip(rect, |painter| {
        painter.with_translate(-(offset as i32), |painter| {
            let mut y = rect.y;
            for (index, item) in list.items.iter().enumerate() {
                let height = heights.get(index).copied().unwrap_or(1);
                let selected = list.selected == Some(index);
                let style = if selected {
                    list.selected_style
                } else {
                    item.style
                };
                let item_rect = Rect::new(rect.x, y, rect.width, height);
                painter.fill(item_rect, style);
                if selected {
                    painter.put_str(rect.x, y, MARKER, Style::default().bold());
                }
                let text_rect = Rect::new(
                    rect.x.saturating_add(LIST_MARKER_WIDTH),
                    y,
                    text_width,
                    height,
                );
                painter.text_node(text_rect, &item.text);
                y = y.saturating_add(height);
            }
        });
    });
}
