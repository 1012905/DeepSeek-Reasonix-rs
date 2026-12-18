//! Measurement pass for the render tree and the shared constraint solver.

use crate::tree::{
    BlockNode, Constraint, ListNode, Node, ScrollNode, StackNode, TableNode, VirtualNode,
};
use crate::{Border, ImageNode, Padding, Size, TextCache, TextNode, WrapMode};

pub fn measure_node(
    node: &Node<'_>,
    max_width: u16,
    max_height: u16,
    cache: &mut TextCache,
) -> Size {
    match node {
        Node::Empty => Size::ZERO,
        Node::Text(text) => measure_text(text, max_width, cache),
        Node::Block(block) => measure_block(block, max_width, max_height, cache),
        Node::Stack(stack) => measure_stack(stack, max_width, max_height, cache),
        Node::List(list) => measure_list(list, max_width, cache),
        Node::Table(table) => measure_table(table, max_width, cache),
        Node::Scroll(ScrollNode { .. }) | Node::Virtual(VirtualNode { .. }) => {
            Size::new(max_width, max_height)
        }
        // The child is painted at `rect` inside the assigned rect and clipped
        // to it, so the rect's extent is what the parent must reserve.
        Node::Area { rect, .. } => {
            Size::new(rect.right().min(max_width), rect.bottom().min(max_height))
        }
        Node::Layers(layers) => layers
            .layers
            .iter()
            .map(|layer| measure_node(&layer.node, max_width, max_height, cache))
            .fold(Size::ZERO, |size, child| {
                Size::new(size.width.max(child.width), size.height.max(child.height))
            }),
        Node::Image(image) => measure_image(image, max_width, max_height),
        Node::Custom(custom) => custom.measure(max_width, max_height, cache),
    }
}

fn measure_text(text: &TextNode, max_width: u16, cache: &mut TextCache) -> Size {
    let wrapped = cache.wrap_node(text, max_width);
    Size::new(wrapped.max_width(), wrapped.height())
}

fn measure_block(
    block: &BlockNode<'_>,
    max_width: u16,
    max_height: u16,
    cache: &mut TextCache,
) -> Size {
    let border = block.border.map_or(Padding::ZERO, |_| Padding::all(1));
    let insets = Padding::new(
        block.padding.top.saturating_add(border.top),
        block.padding.right.saturating_add(border.right),
        block.padding.bottom.saturating_add(border.bottom),
        block.padding.left.saturating_add(border.left),
    );
    let inner_width = max_width.saturating_sub(insets.horizontal());
    let inner_height = max_height.saturating_sub(insets.vertical());
    let child = block
        .child
        .as_ref()
        .map(|child| measure_node(child, inner_width, inner_height, cache))
        .unwrap_or(Size::ZERO);
    Size::new(
        max_width,
        child
            .height
            .saturating_add(insets.vertical())
            .min(max_height),
    )
}

pub(crate) fn measure_stack(
    stack: &StackNode<'_>,
    max_width: u16,
    max_height: u16,
    cache: &mut TextCache,
) -> Size {
    let vertical = matches!(stack.direction, crate::tree::Direction::Vertical);
    let available_main = if vertical { max_height } else { max_width };
    let mut total = 0u16;
    for child in &stack.children {
        let size = measure_node(&child.node, max_width, max_height, cache);
        let intrinsic = if vertical { size.height } else { size.width };
        let main = constraint_size(child.size, intrinsic, available_main);
        total = total.saturating_add(main);
    }
    let gaps = stack
        .gap
        .saturating_mul(u16::try_from(stack.children.len().saturating_sub(1)).unwrap_or(u16::MAX));
    total = total.saturating_add(gaps);
    if vertical {
        Size::new(max_width, total.min(max_height))
    } else {
        Size::new(total.min(max_width), max_height)
    }
}

/// Main-axis size a single constraint asks for given the measured content
/// size. `Fill` has no size of its own, so it falls back to the content size;
/// stacks resolve it from the remaining space instead.
fn constraint_size(constraint: Constraint, intrinsic: u16, available: u16) -> u16 {
    match constraint {
        Constraint::Length(length) => length,
        Constraint::Percent(percent) => {
            u16::try_from(u32::from(available).saturating_mul(u32::from(percent.min(100))) / 100)
                .unwrap_or(u16::MAX)
        }
        Constraint::Min(min) => min.max(intrinsic),
        Constraint::Max(max) => max.min(intrinsic),
        Constraint::Fill(_) => intrinsic,
    }
}

fn measure_list(list: &ListNode, max_width: u16, cache: &mut TextCache) -> Size {
    let text_width = list.text_width(max_width);
    let mut height = 0u16;
    for item in &list.items {
        let item_height = cache.wrap_node(&item.text, text_width).height().max(1);
        height = height.saturating_add(item_height);
    }
    Size::new(max_width, height)
}

pub(crate) fn table_widths(table: &TableNode, available: u16, cache: &mut TextCache) -> Vec<u16> {
    let constraints: Vec<Constraint> = table
        .columns
        .iter()
        .map(|column| column.constraint)
        .collect();
    let intrinsic = intrinsic_widths(table, available, cache);
    solve_sizes(&constraints, &intrinsic, available, 0)
}

/// Natural width of each column that sizes to its content: the widest cell,
/// plus the separator cell every column but the last keeps. Columns with a
/// fixed constraint report zero and ignore the value.
fn intrinsic_widths(table: &TableNode, available: u16, cache: &mut TextCache) -> Vec<u16> {
    let last = table.columns.len().saturating_sub(1);
    table
        .columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            if !matches!(column.constraint, Constraint::Min(_) | Constraint::Max(_)) {
                return 0;
            }
            let content = cell_content_width(table, index, cache);
            if content == 0 {
                return 0;
            }
            let separator = u16::from(index < last);
            content.saturating_add(separator).min(available)
        })
        .collect()
}

fn cell_content_width(table: &TableNode, index: usize, cache: &mut TextCache) -> u16 {
    table
        .header
        .get(index)
        .into_iter()
        .chain(table.rows.iter().filter_map(|row| row.get(index)))
        .map(|cell| cache.wrap(cell, u16::MAX, WrapMode::NoWrap).max_width())
        .max()
        .unwrap_or(0)
}

fn measure_table(table: &TableNode, max_width: u16, cache: &mut TextCache) -> Size {
    if table.columns.is_empty() {
        return Size::ZERO;
    }
    let widths = table_widths(table, max_width, cache);
    let mut height = 0u16;
    if !table.header.is_empty() {
        height = height.saturating_add(row_height(&table.header, &widths, cache));
        if table.separator {
            height = height.saturating_add(1);
        }
    }
    for row in &table.rows {
        height = height.saturating_add(row_height(row, &widths, cache));
    }
    Size::new(
        widths.iter().copied().fold(0u16, u16::saturating_add),
        height,
    )
}

/// Painted width of a table cell. A column keeps one cell for the separator
/// only when another painted column follows, so measurement and painting must
/// use the same width.
pub(crate) fn cell_width(widths: &[u16], index: usize) -> u16 {
    let width = widths.get(index).copied().unwrap_or(0);
    if has_separator(widths, index) {
        width.saturating_sub(1)
    } else {
        width
    }
}

/// True when `index` is followed by a column with a non-zero width.
pub(crate) fn has_separator(widths: &[u16], index: usize) -> bool {
    widths
        .get(index.saturating_add(1)..)
        .is_some_and(|rest| rest.iter().any(|width| *width > 0))
}

pub(crate) fn row_height(row: &[String], widths: &[u16], cache: &mut TextCache) -> u16 {
    widths
        .iter()
        .enumerate()
        .map(|(index, _)| {
            let cell = row.get(index).map_or("", String::as_str);
            cache
                .height(cell, cell_width(widths, index), WrapMode::Wrap)
                .max(1)
        })
        .max()
        .unwrap_or(1)
}

fn measure_image(image: &ImageNode, max_width: u16, max_height: u16) -> Size {
    Size::new(image.width.min(max_width), image.height.min(max_height))
}

/// Distributes a main-axis size over children. `Fill` shares the remaining
/// space; `Min` / `Max` use the measured intrinsic size; overflows are kept
/// and clipped by the parent instead of being silently shrunk.
pub(crate) fn solve_sizes(
    constraints: &[Constraint],
    intrinsic: &[u16],
    available: u16,
    gap: u16,
) -> Vec<u16> {
    let count = constraints.len();
    if count == 0 {
        return Vec::new();
    }
    let gaps = gap.saturating_mul(u16::try_from(count.saturating_sub(1)).unwrap_or(u16::MAX));
    let mut sizes = vec![0u16; count];
    let mut fill_weight = 0u32;
    for (index, constraint) in constraints.iter().enumerate() {
        let intrinsic = intrinsic.get(index).copied().unwrap_or(0);
        match *constraint {
            Constraint::Fill(weight) => {
                fill_weight = fill_weight.saturating_add(weight.max(1) as u32)
            }
            _ => sizes[index] = constraint_size(*constraint, intrinsic, available),
        }
    }

    if fill_weight > 0 {
        let fixed = sizes
            .iter()
            .copied()
            .fold(0u32, |sum, size| sum.saturating_add(u32::from(size)));
        let remaining = u32::from(available)
            .saturating_sub(fixed)
            .saturating_sub(u32::from(gaps));
        let mut left = remaining;
        let mut weight_left = fill_weight;
        for (index, constraint) in constraints.iter().enumerate() {
            if let Constraint::Fill(weight) = *constraint {
                let weight = weight.max(1) as u32;
                let share = if weight_left == weight {
                    left
                } else {
                    remaining.saturating_mul(weight) / fill_weight
                };
                sizes[index] = u16::try_from(share).unwrap_or(u16::MAX);
                left = left.saturating_sub(share);
                weight_left = weight_left.saturating_sub(weight);
            }
        }
    }

    sizes
}

pub(crate) fn border_insets(border: Option<Border>) -> Padding {
    border.map_or(Padding::ZERO, |_| Padding::all(1))
}
