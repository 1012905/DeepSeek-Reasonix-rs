//! Stack layout and painting.

use crate::layout::{measure_node, solve_sizes};
use crate::tree::{Constraint, Direction, Justify, StackNode};
use crate::widget::paint_node;
use crate::{Painter, Rect};

pub(crate) fn paint(stack: &mut StackNode<'_>, rect: Rect, painter: &mut Painter<'_>) {
    if rect.is_empty() || stack.children.is_empty() {
        return;
    }
    let vertical = matches!(stack.direction, Direction::Vertical);
    let available = if vertical { rect.height } else { rect.width };
    let constraints: Vec<Constraint> = stack.children.iter().map(|child| child.size).collect();
    let intrinsic: Vec<u16> = stack
        .children
        .iter()
        .map(|child| {
            let size = measure_node(&child.node, rect.width, rect.height, painter.cache());
            if vertical { size.height } else { size.width }
        })
        .collect();
    let sizes = solve_sizes(&constraints, &intrinsic, available, stack.gap);

    let count = sizes.len();
    let gap_total = stack
        .gap
        .saturating_mul(u16::try_from(count.saturating_sub(1)).unwrap_or(u16::MAX));
    let total = sizes
        .iter()
        .copied()
        .fold(0u16, u16::saturating_add)
        .saturating_add(gap_total);
    let leftover = available.saturating_sub(total);
    let (start_offset, extra_gap, extra_remainder) = match stack.justify {
        Justify::Start => (0, 0, 0),
        Justify::Center => (leftover / 2, 0, 0),
        Justify::End => (leftover, 0, 0),
        Justify::SpaceBetween if count > 1 => {
            let slots = u16::try_from(count - 1).unwrap_or(u16::MAX);
            (0, leftover / slots, leftover % slots)
        }
        Justify::SpaceBetween => (0, 0, 0),
    };

    let mut cursor = if vertical { rect.y } else { rect.x };
    cursor = cursor.saturating_add(start_offset);
    for (index, child) in stack.children.iter_mut().enumerate() {
        let size = sizes[index];
        let child_rect = if vertical {
            Rect::new(rect.x, cursor, rect.width, size)
        } else {
            Rect::new(cursor, rect.y, size, rect.height)
        };
        if !child_rect.is_empty() {
            paint_node(&mut child.node, child_rect, painter);
        }
        cursor = cursor.saturating_add(size);
        if index + 1 < count {
            let remainder = if u16::try_from(index).unwrap_or(u16::MAX) < extra_remainder {
                1
            } else {
                0
            };
            cursor = cursor
                .saturating_add(stack.gap)
                .saturating_add(extra_gap)
                .saturating_add(remainder);
        }
    }
}
