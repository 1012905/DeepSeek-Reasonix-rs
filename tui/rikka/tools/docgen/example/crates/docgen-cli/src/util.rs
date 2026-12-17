//! 横幅与常量。

/// 横幅宽度。
pub const WIDTH: usize = 40;

/// 生成一条横幅。
pub fn banner() -> String {
    "=".repeat(WIDTH)
}
