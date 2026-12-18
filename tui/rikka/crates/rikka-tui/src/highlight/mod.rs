//! 代码分词：围栏标签与文件路径认语言，行级词法出 token span
//!
//! 出口是 [`spans`]（整段源码 → 覆盖全长的 `TextSpan`）、[`SpanCursor`]（按物理行的
//! 字节区间依次裁出要画的一段）、[`spans_or`]（认不得或超预算时回落素色）与
//! [`split_lines`]（一次分词后按行拆开）。语言认不得或超出预算返回 `None`，调用方
//! 回落正文色，与未接入高亮时逐字节一致

mod lang;
mod lexer;

#[cfg(test)]
mod tests;

pub use lang::{Language, from_path, from_tag};
pub use lexer::{
    MAX_HIGHLIGHT_BYTES, MAX_HIGHLIGHT_LINES, SpanCursor, spans, spans_or, spans_with, split_lines,
};
