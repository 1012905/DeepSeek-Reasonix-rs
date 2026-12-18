//! 二维形状集合。
//!
//! [`Circle`] 定义在私有子模块里，通过重导出进入公开面。

mod circle;

pub use circle::Circle;

use crate::Coord;

/// 可求面积的二维形状。
pub trait Shape {
    /// 面积。
    fn area(&self) -> Coord;

    /// 展示名，默认取 `"shape"`。
    fn name(&self) -> &'static str {
        "shape"
    }
}

/// 轴对齐矩形。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// 宽。
    pub width: Coord,
    /// 高。
    pub height: Coord,
}

impl Rect {
    /// 构造矩形。
    pub fn new(width: Coord, height: Coord) -> Self {
        Self { width, height }
    }
}

impl Shape for Rect {
    fn area(&self) -> Coord {
        self.width * self.height
    }

    fn name(&self) -> &'static str {
        "rect"
    }
}
