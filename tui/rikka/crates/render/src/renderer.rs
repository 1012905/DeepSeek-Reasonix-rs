//! 渲染入口：把一棵树画进一帧

use tui_core::{Frame, TextCache};

use crate::tree::Node;

/// 持有跨帧复用的文本测量缓存
#[derive(Default)]
pub struct Renderer {
    cache: TextCache,
}

impl Renderer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cache(&mut self) -> &mut TextCache {
        &mut self.cache
    }

    pub fn render(&mut self, width: u16, height: u16, root: &mut Node<'_>) -> Frame {
        let mut frame = Frame::new(width, height);
        let rect = frame.canvas().rect();
        frame.paint(&mut self.cache, |painter| {
            crate::widget::paint_node(root, rect, painter);
        });
        frame
    }
}
