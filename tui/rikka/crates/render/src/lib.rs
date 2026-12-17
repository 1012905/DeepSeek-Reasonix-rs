//! 渲染树、布局与绘制分派
//!
//! 画布、样式、文本测量、帧与命中区在 `tui-core`；这里把它们照原样重导出，
//! 上层继续 `use tui_render::…` 即可拿到全套绘制词汇

mod layout;
mod renderer;
mod tree;
mod widget;

pub use layout::measure_node;
pub use renderer::Renderer;
pub use tree::{
    BlockNode, Column, Constraint, CustomPaint, Direction, ImageNode, Justify, Layer, LayersNode,
    ListItem, ListNode, Node, ScrollNode, ScrollState, StackChild, StackNode, TableNode,
    VirtualNode, VirtualPosition, VirtualSource, VirtualState,
};
pub use tui_core::*;
