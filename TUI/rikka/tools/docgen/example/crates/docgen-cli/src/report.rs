//! 报表格式化，二进制内部模块。

/// 生成一行形状报表。
pub fn describe(name: &str, value: f64) -> String {
    format!("{name}: {value:.2}")
}
