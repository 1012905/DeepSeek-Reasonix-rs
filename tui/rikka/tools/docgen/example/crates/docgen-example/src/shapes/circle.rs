//! 私有子模块：`Circle` 只通过父模块重导出。

use std::f64::consts::PI;

use crate::{Coord, Shape};

/// 圆。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Circle {
    /// 半径。
    pub radius: Coord,
}

impl Circle {
    /// 单位圆。
    pub fn unit() -> Self {
        Self { radius: 1.0 }
    }
}

impl Shape for Circle {
    fn area(&self) -> Coord {
        PI * self.radius * self.radius
    }

    fn name(&self) -> &'static str {
        "circle"
    }
}
