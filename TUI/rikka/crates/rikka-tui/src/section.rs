//! 分区头与横线：标签、可选计数，以及一条补到右沿的线
//!
//! 表单与表格靠它分段：标签说明这一段是什么，计数给出规模，线把右侧空白
//! 收成一条边界。线只画到当前的矩形宽度，不参与命中

use tui_render::{CustomPaint, Node, Painter, Rect, Size, Style, TextCache};

use crate::text;

/// 分区头：`标签 计数 ─────────`
pub struct Section {
    label: String,
    count: Option<String>,
    label_style: Style,
    count_style: Style,
    rule_style: Style,
}

impl Section {
    pub fn new(label: impl Into<String>, label_style: Style, rule_style: Style) -> Self {
        Self {
            label: label.into(),
            count: None,
            label_style,
            count_style: label_style,
            rule_style,
        }
    }

    /// 标签右侧的计数；字色默认跟标签一致，必要时另给一档
    pub fn count(mut self, count: impl std::fmt::Display, style: Style) -> Self {
        self.count = Some(count.to_string());
        self.count_style = style;
        self
    }
}

impl CustomPaint for Section {
    fn measure(&self, max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(max_width, 1)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        if rect.width == 0 {
            return;
        }
        let mut x = rect.x;
        let label = text::truncate(&self.label, rect.width);
        painter.put_str(x, rect.y, &label, self.label_style);
        x = x.saturating_add(text::width(&label));
        if let Some(count) = &self.count {
            let room = rect.right().saturating_sub(x).saturating_sub(2);
            if room > 1 {
                x = x.saturating_add(1);
                let count = text::truncate(count, room);
                painter.put_str(x, rect.y, &count, self.count_style);
                x = x.saturating_add(text::width(&count));
            }
        }
        // 线与标签之间留一列：线不贴字
        x = x.saturating_add(1);
        if x < rect.right() {
            let line = "─".repeat(usize::from(rect.right().saturating_sub(x)));
            painter.put_str(x, rect.y, &line, self.rule_style);
        }
    }
}

pub fn head(section: Section) -> Node<'static> {
    Node::Custom(Box::new(section))
}

/// 一根横贯当前宽度的细线：页眉、动作栏与正文的分界
pub fn line(style: Style) -> Node<'static> {
    Node::Custom(Box::new(Line { style }))
}

struct Line {
    style: Style,
}

impl CustomPaint for Line {
    fn measure(&self, max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(max_width, 1)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        if rect.width == 0 {
            return;
        }
        let line = "─".repeat(usize::from(rect.width));
        painter.put_str(rect.x, rect.y, &line, self.style);
    }
}

#[cfg(test)]
mod tests {
    use tui_render::{Color, Renderer, Style};

    use super::*;

    #[test]
    fn a_section_head_puts_the_rule_after_the_count() {
        let ink = Style::new().fg(Color::Rgb(200, 200, 200));
        let mut node = head(Section::new("模型", ink, ink).count(9, ink));
        let mut renderer = Renderer::new();
        let frame = renderer.render(20, 1, &mut node);
        // 标签后留一格计数、再留一格空隙画线
        assert!(
            frame.snapshot().text().starts_with("模型 9 ─"),
            "{}",
            frame.snapshot().text()
        );
    }

    #[test]
    fn a_rule_fills_its_whole_width() {
        let ink = Style::new().fg(Color::Rgb(200, 200, 200));
        let mut node = line(ink);
        let mut renderer = Renderer::new();
        let frame = renderer.render(12, 1, &mut node);
        assert_eq!(frame.snapshot().text().trim_end(), "────────────");
    }
}
