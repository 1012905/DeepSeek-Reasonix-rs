//! 面板几何：尺寸由窗口自己按内容算，摆放只有这一份算术

use tui_render::Rect;

/// 边框与左右内边距占掉的列数：面板内宽 = 外宽 - 它
pub const PANEL_CHROME: u16 = 4;

/// 面板内宽；`panel` 的 `padding(0, 1, 0, 1)` 与它必须一起改
pub fn inner_width(width: u16) -> u16 {
    width.saturating_sub(PANEL_CHROME).max(1)
}

/// 面板挂在内容区的哪里
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    /// 内容区正中：确认框、选择器、轨迹、图片预览
    Center,
    /// 贴在输入位上沿、水平居中：请求面板、历史
    AboveInput,
    /// 贴输入位上沿并内缩两列起头：补全列表跟着光标那一侧，不从卡片中间起
    AboveInputLeft,
    /// 铺满内容区宽度，高度由窗口给：全屏草稿
    Fill,
}

/// 面板要占的尺寸；高度几乎都由窗口按内容量出来
#[derive(Debug, Clone, Copy)]
pub struct Extent {
    pub width: u16,
    pub height: u16,
}

/// 摆放并夹在内容区里；`bounds` 是内容区，`input` 是输入位这一帧的矩形
pub fn place(extent: Extent, anchor: Anchor, bounds: Rect, input: Rect) -> Rect {
    let width = extent.width.min(bounds.width).max(1);
    let height = extent.height.min(bounds.height).max(1);
    match anchor {
        Anchor::Center => Rect::new(
            bounds.x + bounds.width.saturating_sub(width) / 2,
            bounds.y + bounds.height.saturating_sub(height) / 2,
            width,
            height,
        ),
        Anchor::AboveInput => Rect::new(
            bounds.x + bounds.width.saturating_sub(width) / 2,
            input.y.saturating_sub(height).max(bounds.y),
            width,
            height,
        ),
        Anchor::AboveInputLeft => Rect::new(
            (input.x + 2).min(bounds.right().saturating_sub(width)),
            input.y.saturating_sub(height).max(bounds.y),
            width,
            height,
        ),
        // 铺满时宽度只听内容区：窗口给的宽度只用于算内宽
        Anchor::Fill => Rect::new(bounds.x, bounds.y, bounds.width, height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOUNDS: Rect = Rect::new(0, 20, 100, 40);
    const INPUT: Rect = Rect::new(10, 55, 80, 3);

    #[test]
    fn center_sits_in_the_middle_of_the_content_area() {
        let rect = place(
            Extent {
                width: 60,
                height: 6,
            },
            Anchor::Center,
            BOUNDS,
            INPUT,
        );
        assert_eq!(rect, Rect::new(20, 37, 60, 6));
    }

    #[test]
    fn above_input_keeps_its_bottom_edge_on_the_input() {
        let rect = place(
            Extent {
                width: 90,
                height: 12,
            },
            Anchor::AboveInput,
            BOUNDS,
            INPUT,
        );
        assert_eq!(rect.bottom(), INPUT.y);
        assert_eq!(rect, Rect::new(5, 43, 90, 12));
    }

    #[test]
    fn above_input_stops_at_the_content_top() {
        let tall = Extent {
            width: 80,
            height: 36,
        };
        assert_eq!(place(tall, Anchor::AboveInput, BOUNDS, INPUT).y, BOUNDS.y);
    }

    #[test]
    fn above_input_left_starts_two_columns_into_the_field() {
        let rect = place(
            Extent {
                width: 64,
                height: 6,
            },
            Anchor::AboveInputLeft,
            BOUNDS,
            INPUT,
        );
        assert_eq!(rect, Rect::new(12, 49, 64, 6));
    }

    #[test]
    fn above_input_left_never_leaves_the_content_area() {
        let pushed = Rect::new(60, 55, 60, 3);
        let rect = place(
            Extent {
                width: 45,
                height: 4,
            },
            Anchor::AboveInputLeft,
            BOUNDS,
            pushed,
        );
        assert_eq!(rect.right(), BOUNDS.right());
    }

    #[test]
    fn fill_ignores_the_requested_width() {
        let rect = place(
            Extent {
                width: 10,
                height: 30,
            },
            Anchor::Fill,
            BOUNDS,
            INPUT,
        );
        assert_eq!(rect, Rect::new(0, 20, 100, 30));
    }

    #[test]
    fn a_panel_never_grows_past_the_content_area() {
        let huge = Extent {
            width: 400,
            height: 400,
        };
        let rect = place(huge, Anchor::Center, BOUNDS, INPUT);
        assert_eq!((rect.width, rect.height), (BOUNDS.width, BOUNDS.height));
    }
}
