//! 名为 `index` 的模块。
//!
//! docgen 把它写到 `docgen-example/index/index.md`，不会覆盖 crate 根页 `index.md`。

/// 把区间 `0..n` 收集成索引表。
pub fn build(n: usize) -> Vec<usize> {
    (0..n).collect()
}
