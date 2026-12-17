//! Table painting with solved column widths.

use crate::layout::{cell_width, has_separator, row_height, table_widths};

use crate::tree::TableNode;
use crate::{Painter, Rect, Style, WrapMode};

pub(crate) fn paint(table: &mut TableNode, rect: Rect, painter: &mut Painter<'_>) {
    if rect.is_empty() || table.columns.is_empty() {
        return;
    }
    let widths = table_widths(table, rect.width, painter.cache());
    let table_width = widths
        .iter()
        .copied()
        .fold(0u16, u16::saturating_add)
        .min(rect.width);
    let mut y = rect.y;

    if !table.header.is_empty() {
        let height = row_height(&table.header, &widths, painter.cache());
        paint_row(
            table,
            &table.header,
            &widths,
            rect,
            y,
            height,
            table.header_style,
            painter,
        );
        y = y.saturating_add(height);
        if table.separator && y < rect.bottom() {
            draw_separator(rect.x, table_width, y, table.border_style, painter);
            y = y.saturating_add(1);
        }
    }

    for row in &table.rows {
        if y >= rect.bottom() {
            break;
        }
        let height = row_height(row, &widths, painter.cache());
        paint_row(
            table,
            row,
            &widths,
            rect,
            y,
            height,
            table.cell_style,
            painter,
        );
        y = y.saturating_add(height);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_row(
    table: &TableNode,
    row: &[String],
    widths: &[u16],
    rect: Rect,
    y: u16,
    height: u16,
    style: Style,
    painter: &mut Painter<'_>,
) {
    let mut x = rect.x;
    for (index, width) in widths.iter().copied().enumerate() {
        if width == 0 {
            continue;
        }
        let align = table
            .columns
            .get(index)
            .map_or(crate::Align::Left, |column| column.align);
        let text = row.get(index).map_or("", String::as_str);
        painter.text(
            Rect::new(x, y, cell_width(widths, index), height),
            text,
            style,
            WrapMode::Wrap,
            align,
        );
        if has_separator(widths, index) {
            for offset in 0..height {
                painter.put_str(
                    x.saturating_add(width.saturating_sub(1)),
                    y.saturating_add(offset),
                    "│",
                    table.border_style,
                );
            }
        }
        x = x.saturating_add(width);
    }
}

fn draw_separator(x: u16, width: u16, y: u16, style: Style, painter: &mut Painter<'_>) {
    for offset in 0..width {
        painter.put_str(x.saturating_add(offset), y, "─", style);
    }
}
