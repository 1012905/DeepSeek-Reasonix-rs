//! 无媒体构建的占位块：虚线框 + 类型文案，尺寸按原媒体块的行数预留
//!
//! 全量构建里这块位置由 `media` 模块画真实缩略图/公式/流程图；这里只保留
//! 相同的占位高度，让两种构建的正文行数与滚动位置一致

use tui_render::{Align, Border, BorderSet, Painter, Rect, WrapMode};

use rikka_tui::theme::Theme;

/// 占位框的下限：再小就放不下边框与一行文案
const MIN: (u16, u16) = (10, 3);

const IMAGE_COLUMNS: u16 = 40;
const IMAGE_ROWS: u16 = 12;
const MATH_COLUMNS: u16 = 40;
const MATH_ROWS: u16 = 6;
const MERMAID_COLUMNS: u16 = 60;
const MERMAID_ROWS: u16 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaceholderKind {
    Image,
    Math,
    Mermaid,
}

impl PlaceholderKind {
    const fn columns(self) -> u16 {
        match self {
            Self::Image => IMAGE_COLUMNS,
            Self::Math => MATH_COLUMNS,
            Self::Mermaid => MERMAID_COLUMNS,
        }
    }

    pub(crate) const fn rows(self) -> u16 {
        match self {
            Self::Image => IMAGE_ROWS,
            Self::Math => MATH_ROWS,
            Self::Mermaid => MERMAID_ROWS,
        }
    }
}

/// 一条占位行：高度固定，绘制时按行矩形裁切
#[derive(Debug, Clone)]
pub(crate) struct Placeholder {
    pub(crate) kind: PlaceholderKind,
    pub(crate) label: String,
    pub(crate) height: u16,
    pub(crate) theme: Theme,
}

impl Placeholder {
    pub(crate) fn new(kind: PlaceholderKind, label: impl Into<String>, theme: Theme) -> Self {
        Self {
            kind,
            label: label.into(),
            height: kind.rows(),
            theme,
        }
    }

    pub(crate) fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        let area = Rect::new(
            rect.x,
            rect.y,
            rect.width.min(self.kind.columns()),
            rect.height.min(self.height),
        );
        if paint_box(area, &self.label, &self.theme, painter) {
            return;
        }
        painter.text(
            rect,
            &self.label,
            self.theme.dim(),
            WrapMode::Truncate,
            Align::Left,
        );
    }
}

/// 虚线框：框内水平与垂直居中一行文案；太小放不下时返回 `false`
fn paint_box(rect: Rect, label: &str, theme: &Theme, painter: &mut Painter<'_>) -> bool {
    if rect.width < MIN.0 || rect.height < MIN.1 {
        return false;
    }
    painter.border(rect, Border::new(BorderSet::Dashed).style(theme.border()));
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
