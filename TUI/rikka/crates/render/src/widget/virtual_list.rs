//! Lazy virtual list painting.

use crate::tree::{VirtualNode, VirtualPosition, VirtualSource, VirtualState};
use crate::{Painter, Rect, TextCache};

/// 一帧的起点：第一条要画的行，以及它被视口上沿挡住的行数
///
/// `cut` 恒小于这一行的高度，所以视口第一行一定属于 `start`
struct Window {
    start: usize,
    cut: u16,
}

pub(crate) fn paint(node: &mut VirtualNode, rect: Rect, painter: &mut Painter<'_>) {
    if rect.is_empty() {
        return;
    }
    let width = rect.width;
    let mut state = node.state.borrow_mut();
    state.sync(node.source.as_ref(), width);
    if node.source.is_empty() {
        return;
    }

    let window = locate(
        &mut state,
        node.source.as_ref(),
        width,
        rect.height,
        painter.cache(),
    );

    painter.with_clip(rect, |painter| {
        // Rows are laid out downwards from the anchor: heights measured in this
        // frame move the following rows, so the index only fixes the start.
        let mut top = -i64::from(window.cut);
        let mut index = window.start;
        while index < node.source.len() {
            if top >= i64::from(rect.height) {
                break;
            }
            let height = state.height_of(index, node.source.as_ref(), width, painter.cache());
            if height > 0 && top + i64::from(height) > 0 {
                painter.with_translate(top as i32, |painter| {
                    node.source.paint(
                        index,
                        Rect::new(rect.x, rect.y, rect.width, height),
                        painter,
                    );
                });
            }
            top += i64::from(height);
            index += 1;
        }
    });
}

/// 解出本帧的起点行。位置锚在行上，所以本帧的测量不会改变它；
/// 只有贴底要从末尾反推
fn locate(
    state: &mut VirtualState,
    source: &dyn VirtualSource,
    width: u16,
    viewport: u16,
    cache: &mut TextCache,
) -> Window {
    state.settle_bottom(viewport, source, width, cache);
    match state.position {
        VirtualPosition::Bottom => {
            let (start, cut) = state.bottom_row(source, width, viewport, cache);
            Window { start, cut }
        }
        VirtualPosition::Row { index, cut } => {
            // 行重建后可能变矮，锚点跟着收进来，下一帧仍然落在这一行上
            let height = state.height_of(index, source, width, cache);
            let cut = cut.min(height.saturating_sub(1));
            state.position = VirtualPosition::Row { index, cut };
            Window { start: index, cut }
        }
    }
}
