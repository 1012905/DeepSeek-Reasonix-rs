//! 状态标签：一枚带底色的短词，右对齐成组
//!
//! 卡片抬头用它说明协议、密钥与脏状态：底色由调用方给，文字左右各留一列，
//! 成组时左端先被挤掉——窄到放不下时宁可少一枚，也不把字裁半截

use tui_render::{CustomPaint, Node, Painter, Rect, Size, Style, TextCache};

use crate::text;

/// 标签之间的空隙；标签自带左右各一列内边距
pub const GAP: u16 = 1;

#[derive(Debug, Clone)]
pub struct Chip {
    text: String,
    style: Style,
}

impl Chip {
    pub fn new(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }

    pub fn width(&self) -> u16 {
        text::width(&self.text).saturating_add(2)
    }
}

/// 一组标签占的列数
pub fn group_width(chips: &[Chip]) -> u16 {
    let inner: u16 = chips.iter().map(Chip::width).sum();
    let gaps = GAP.saturating_mul(u16::try_from(chips.len().saturating_sub(1)).unwrap_or(0));
    inner.saturating_add(gaps)
}

/// 右对齐的一组标签：放不下时从头丢，剩下的仍贴右沿
pub fn group(chips: Vec<Chip>) -> Node<'static> {
    Node::Custom(Box::new(Group { chips }))
}

struct Group {
    chips: Vec<Chip>,
}

impl CustomPaint for Group {
    fn measure(&self, max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(group_width(&self.chips).min(max_width), 1)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        let mut used = group_width(&self.chips);
        let mut start = 0;
        while start + 1 < self.chips.len() && used > rect.width {
            used = used.saturating_sub(self.chips[start].width().saturating_add(GAP));
            start += 1;
        }
        let mut x = rect.right().saturating_sub(used.min(rect.width));
        for chip in &self.chips[start..] {
            let width = chip.width().min(rect.right().saturating_sub(x));
            if width == 0 {
                break;
            }
            painter.fill(Rect::new(x, rect.y, width, 1), chip.style);
            let inner = text::truncate(&chip.text, width.saturating_sub(2));
            painter.put_str(x.saturating_add(1), rect.y, &inner, chip.style);
            x = x.saturating_add(width).saturating_add(GAP);
        }
    }
}

#[cfg(test)]
mod tests {
    use tui_render::{Color, Renderer, Style};

    use super::*;

    fn chip(text: &str) -> Chip {
        Chip::new(
            text,
            Style::new()
                .fg(Color::Rgb(220, 220, 220))
                .bg(Color::Rgb(40, 40, 40)),
        )
    }

    #[test]
    fn a_group_hugs_the_right_edge() {
        let mut node = group(vec![chip("anthropic"), chip("密钥已存")]);
        let mut renderer = Renderer::new();
        let frame = renderer.render(30, 1, &mut node);
        let text = frame.snapshot().text();
        // 总宽 22，右贴 30 列：组从第 9 列起，末尾落在右沿前一格
        assert!(text.starts_with("         anthropic"), "{text:?}");
        assert!(text.ends_with("密钥已存"), "{text:?}");
    }

    #[test]
    fn a_narrow_row_drops_leading_chips_instead_of_clipping() {
        let mut node = group(vec![chip("anthropic"), chip("密钥已存")]);
        let mut renderer = Renderer::new();
        let frame = renderer.render(10, 1, &mut node);
        let text = frame.snapshot().text();
        assert!(!text.contains("anthropic"), "{text:?}");
        assert!(text.contains("密钥已存"), "{text:?}");
    }
}
