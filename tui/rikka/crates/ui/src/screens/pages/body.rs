//! 只读页的正文：标题、行清单、可点行与底栏
//!
//! 只拼装，不自绘：标题与每行是一段文本，可点行是一个命中块，底栏是
//! 组件层的提示行

use tui_render::{Node, Rect, Style, TextNode, WrapMode};

use super::{BACK_HIT, LineKind};
use crate::i18n::t;
use rikka_tui::button::{self, Button};
use rikka_tui::node;
use rikka_tui::text;
use rikka_tui::theme::Theme;

pub(super) struct PageBody<'a> {
    pub title: &'a str,
    pub lines: &'a [(String, LineKind)],
    /// 可点击行：相对行列表的索引 → 设置行号
    pub hit_rows: &'a [(u32, usize)],
    pub offset: u32,
    /// 底栏按钮的悬停命中 id
    pub hover: Option<&'a str>,
    pub theme: Theme,
    /// 非焦点列：底栏提示行退一档
    pub faint: bool,
    pub width: u16,
    pub height: u16,
}

pub(super) fn page_body(body: &PageBody<'_>) -> Node<'static> {
    let theme = body.theme;
    let width = body.width;
    let height = body.height;
    let body_height = height.saturating_sub(2);
    let start = body.offset as usize;
    let mut layers = vec![node::text(
        Rect::new(0, 0, width, 1),
        TextNode::styled(body.title, theme.accent_bold()).wrap(WrapMode::NoWrap),
    )];
    for (slot, (line, kind)) in body
        .lines
        .iter()
        .skip(start)
        .take(usize::from(body_height))
        .enumerate()
    {
        let style = style_for(*kind, theme);
        layers.push(node::text(
            Rect::new(0, 1 + slot as u16, width, 1),
            TextNode::styled(text::truncate(line, width), style).wrap(WrapMode::NoWrap),
        ));
    }
    for (line, row) in body.hit_rows {
        let line = *line as usize;
        if line < start || line >= start + usize::from(body_height) {
            continue;
        }
        let y = 1 + u16::try_from(line - start).unwrap_or(0);
        layers.push(node::hit(
            Rect::new(0, y, width, 1),
            format!("settings:{row}"),
        ));
    }
    // 滚动只是说明（滚轮本来就能滚），返回是可点的
    let items = vec![
        button::Item::label(t("help.footer_scroll")),
        button::Item::button(Button::new(BACK_HIT, t("help.footer_back"), theme.dim())),
    ];
    let items = button::fit(items, width);
    layers.push(Node::Area {
        rect: Rect::new(0, height.saturating_sub(1), width, 1),
        child: Box::new(button::row_node(items, body.hover, theme, body.faint)),
    });
    node::layers(layers)
}

fn style_for(kind: LineKind, theme: Theme) -> Style {
    match kind {
        LineKind::Section => theme.accent_bold(),
        LineKind::Body => theme.body(),
        LineKind::Dim => theme.dim(),
        LineKind::Good => theme.accent(),
        LineKind::Warn => theme.warning(),
        LineKind::Bad => theme.error(),
        LineKind::Selected => theme.accent_bold().bg(theme.accent_soft),
    }
}
