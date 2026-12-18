//! `docgen-example`：用来演示 docgen 的示例库。
//!
//! 覆盖模块、重导出、泛型、trait 与 impl 的文档产出。

mod internal;

pub mod index;
pub mod shapes;

pub use internal::SecretSauce;
pub use shapes::{Circle, Rect, Shape};

/// 坐标分量。
pub type Coord = f64;

/// 版本号。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 默认问候语。
pub static GREETING: &str = "hello, docgen";

/// 二维点。
///
/// 坐标是 [`Coord`]。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// 横坐标。
    pub x: Coord,
    /// 纵坐标。
    pub y: Coord,
    /// 不参与比较的标签；私有字段在文档里折叠。
    label: Option<&'static str>,
}

impl Point {
    /// 原点。
    pub const ORIGIN: Self = Self {
        x: 0.0,
        y: 0.0,
        label: None,
    };

    /// 用坐标构造点。
    pub fn new(x: Coord, y: Coord) -> Self {
        Self { x, y, label: None }
    }

    /// 到原点的欧氏距离。
    pub fn norm(&self) -> Coord {
        (self.x * self.x + self.y * self.y).sqrt()
    }
}

/// 三原色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    /// 红。
    Red,
    /// 绿。
    Green,
    /// 蓝。
    Blue,
}

impl Color {
    /// 是否是暖色。
    pub fn is_warm(self) -> bool {
        matches!(self, Self::Red)
    }
}

/// 仅用于内部调试，`#[doc(hidden)]` 不会出现在文档里。
#[doc(hidden)]
pub fn hidden_helper() -> usize {
    42
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_is_zero() {
        assert_eq!(Point::ORIGIN.norm(), 0.0);
    }
}
