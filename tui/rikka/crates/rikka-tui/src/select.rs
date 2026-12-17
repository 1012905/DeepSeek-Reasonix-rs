//! 列表行：标记、截断与整行底色，两条绘制后端
//!
//! 选择器、补全、历史、最近会话与会话屏都是"一行一条、选中整行高亮"的列表。
//! 浮层里的行各占一个单行节点，[`SelectRow::text_span`] 只出文字，整行底色
//! 由 `surface::list_row` 另铺一层；整屏自绘的地方用 [`SelectRow::paint`]。
//! 截断只有这一份
//!
//! 轨迹屏不用这两条：一行里有多段颜色，它自己按段落笔

use tui_render::{Align, CursorIcon, HitRegion, Painter, Rect, Style, TextSpan, WrapMode};

use crate::text;

/// 一行可选文本。`prefix` 是行首标记（`● ` / `○ ` / 空格），宽度由调用方
/// 自己对齐；`fill` 只画底色，前景仍归 `style`
#[derive(Debug, Clone, Copy)]
pub struct SelectRow<'a> {
    prefix: &'a str,
    text: &'a str,
    style: Style,
    fill: Option<Style>,
    align: Align,
}

impl<'a> SelectRow<'a> {
    pub fn new(text: &'a str, style: Style) -> Self {
        Self {
            prefix: "",
            text,
            style,
            fill: None,
            align: Align::Left,
        }
    }

    pub fn prefix(mut self, prefix: &'a str) -> Self {
        self.prefix = prefix;
        self
    }

    pub fn fill(mut self, fill: Style) -> Self {
        self.fill = Some(fill);
        self
    }

    /// 只对 [`SelectRow::paint`] 生效；文本路径始终左对齐
    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    /// 带前缀的整行文本，按显示宽度截断
    fn text(&self, width: u16) -> String {
        text::truncate(&format!("{}{}", self.prefix, self.text), width)
    }

    /// 整行底色由调用方另铺一层；文字段只带前景，不补空格
    ///
    /// 补出来的空格若并进可选文字，拖到行尾就会选中一段看不见的空白；
    /// 反色高亮一压，选区右侧整条变白。
    pub fn text_span(&self, width: u16) -> TextSpan {
        TextSpan::new(self.text(width), self.style)
    }

    pub fn fill_style(&self) -> Option<Style> {
        self.fill
    }

    /// 自绘路径：先铺底色再写字，命中覆盖整行矩形
    pub fn paint(&self, painter: &mut Painter<'_>, rect: Rect, hit: Option<&str>, pointer: bool) {
        if let Some(fill) = self.fill {
            painter.fill(rect, fill);
        }
        let line = self.text(rect.width);
        match self.align {
            Align::Left => painter.put_str(rect.x, rect.y, &line, self.style),
            align => painter.text(rect, &line, self.style, WrapMode::NoWrap, align),
        }
        if let Some(id) = hit {
            let region = HitRegion::new(id.to_owned(), rect);
            painter.add_hit(if pointer {
                region.cursor(CursorIcon::Pointer)
            } else {
                region
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style() -> Style {
        Style::new()
    }

    #[test]
    fn a_plain_row_truncates_without_padding() {
        let row = SelectRow::new("abcdef", style()).prefix("● ");
        assert_eq!(row.text(10), "● abcdef");
        assert_eq!(row.text(6), "● abc…");
    }

    #[test]
    fn a_filled_row_keeps_padding_out_of_the_text_span() {
        let fg = Style::new().fg(tui_render::Color::Rgb(1, 2, 3));
        let bg = Style::new().bg(tui_render::Color::Rgb(4, 5, 6));
        let row = SelectRow::new("ab", fg).prefix("● ").fill(bg);
        let span = row.text_span(6);
        assert_eq!(span.text, "● ab");
        assert_eq!(span.style.bg, None, "底色不该并进可选文字");
        assert_eq!(row.fill_style().and_then(|fill| fill.bg), bg.bg);
    }
}
