//! 成品转文本节点：文本直出，栅格与图片走半块；加载期画占位框

use tui_media::{Artwork, picture};
use tui_render::{
    Align, Border, BorderSet, Color, Painter, Rect, Style, TextNode, TextSpan, WrapMode,
};

use super::rgb;
use rikka_tui::theme::Theme;

/// 占位框的下限：再小就放不下边框与一行文案
const PLACEHOLDER_MIN: (u16, u16) = (10, 3);

/// 图片等待期的占位框：圆角线框，框内垂直与水平居中一行文案
/// 盒子太小放不下时返回 `false`，由调用方改画单行文案
pub fn placeholder_box(rect: Rect, label: &str, theme: &Theme, painter: &mut Painter<'_>) -> bool {
    if rect.width < PLACEHOLDER_MIN.0 || rect.height < PLACEHOLDER_MIN.1 {
        return false;
    }
    painter.border(rect, Border::new(BorderSet::Rounded).style(theme.border()));
    let inner = Rect::new(
        rect.x.saturating_add(1),
        rect.y.saturating_add(1),
        rect.width.saturating_sub(2),
        rect.height.saturating_sub(2),
    );
    let y = inner.y.saturating_add(inner.height.saturating_sub(1) / 2);
    painter.text(
        Rect::new(inner.x, y, inner.width, 1),
        label,
        theme.dim(),
        WrapMode::Truncate,
        Align::Center,
    );
    true
}

pub fn artwork_node(artwork: &Artwork, theme: &Theme) -> TextNode {
    match artwork {
        Artwork::Lines(lines) => {
            let mut spans = Vec::new();
            for (index, line) in lines.iter().enumerate() {
                if index > 0 {
                    spans.push(TextSpan::new("\n", Style::new()));
                }
                let mut style = Style::new().fg(theme.text);
                if line.style.bold {
                    style = style.bold();
                }
                if line.style.dim {
                    style = style.dim();
                }
                spans.push(TextSpan::new(line.text.as_str(), style));
            }
            TextNode::from_spans(spans).wrap(WrapMode::NoWrap)
        }
        Artwork::Raster(surface) => halfblock_node(surface, theme),
        Artwork::Image(image) => halfblock_node(&image.surface, theme),
    }
}

pub fn halfblock_node(surface: &tui_render::ImageSurface, theme: &Theme) -> TextNode {
    let background = rgb(theme.background, [255, 255, 255]);
    let mut spans = Vec::new();
    for (index, row) in picture::halfblocks(surface, background).iter().enumerate() {
        if index > 0 {
            spans.push(TextSpan::new("\n", Style::new()));
        }
        for cell in &row.cells {
            let style = Style::new()
                .fg(Color::Rgb(cell.top[0], cell.top[1], cell.top[2]))
                .bg(Color::Rgb(cell.bottom[0], cell.bottom[1], cell.bottom[2]));
            spans.push(TextSpan::new("▀", style));
        }
    }
    TextNode::from_spans(spans).wrap(WrapMode::NoWrap)
}
