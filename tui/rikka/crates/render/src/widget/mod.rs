//! Widget painting dispatch.

mod block;
mod image;
mod list;
mod scroll;
mod stack;
mod table;
mod virtual_list;

use crate::tree::Node;
use crate::{Painter, Rect};

pub(crate) fn paint_node(node: &mut Node<'_>, rect: Rect, painter: &mut Painter<'_>) {
    if rect.is_empty() {
        return;
    }
    match node {
        Node::Empty => {}
        Node::Text(text) => painter.text_node(rect, text),
        Node::Block(block) => block::paint(block, rect, painter),
        Node::Stack(stack) => stack::paint(stack, rect, painter),
        Node::List(list) => list::paint(list, rect, painter),
        Node::Table(table) => table::paint(table, rect, painter),
        Node::Scroll(scroll) => scroll::paint(scroll, rect, painter),
        Node::Virtual(virtual_list) => virtual_list::paint(virtual_list, rect, painter),
        Node::Area { rect: area, child } => {
            let placed = Rect::new(
                rect.x.saturating_add(area.x),
                rect.y.saturating_add(area.y),
                area.width,
                area.height,
            );
            painter.with_clip(rect.intersect(placed), |painter| {
                paint_node(child, placed, painter)
            })
        }
        Node::Layers(layers) => {
            for layer in layers.layers.iter_mut() {
                let z = painter.next_z();
                painter.with_z(z, |painter| {
                    if let Some(surface) = layer.opaque {
                        painter.block(surface);
                    }
                    paint_node(&mut layer.node, rect, painter);
                });
            }
        }
        Node::Image(image) => image::paint(image, rect, painter),
        Node::Custom(custom) => custom.paint(rect, painter),
    }
}
