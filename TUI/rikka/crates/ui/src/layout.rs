//! 版面常量：页边距与正文滚动轨
//!
//! 各屏共用的内容区换算。对话屏自己的高度阶梯（输入卡、状态、待办与 pill）
//! 在 `screens/chat/layout.rs`，那边按内容区高度决定撤掉哪个装饰

use tui_render::Rect;

pub const PAGE_X: u16 = 2;
pub const PAGE_Y: u16 = 1;
pub const GUTTER_MIN_WIDTH: u16 = 60;
pub const GUTTER_WIDTH: u16 = 2;

pub fn content_rect(width: u16, height: u16) -> Rect {
    Rect::new(
        PAGE_X,
        PAGE_Y,
        width.saturating_sub(PAGE_X.saturating_mul(2)),
        height.saturating_sub(PAGE_Y.saturating_mul(2)),
    )
}
