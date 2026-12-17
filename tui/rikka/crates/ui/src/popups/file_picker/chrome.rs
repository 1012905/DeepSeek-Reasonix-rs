//! 左侧栏（分节 + 高亮 + 命中）与导航栏面包屑
//!
//! 只拼装，不自绘：每行是一段文本，悬停/选中是底色层，点击是一层命中区

use tui_render::{Node, Rect, TextNode, WrapMode};

use super::CRUMB_PREFIX;
use super::nav::Crumb;
use rikka_tui::node;
use rikka_tui::surface::fit;
use rikka_tui::text;
use rikka_tui::theme::Theme;

pub(super) struct SidebarLine {
    text: String,
    kind: SidebarKind,
}

enum SidebarKind {
    Blank,
    Header,
    Item {
        id: String,
        active: bool,
        hovered: bool,
    },
}

impl SidebarLine {
    pub(super) fn blank() -> Self {
        Self {
            text: String::new(),
            kind: SidebarKind::Blank,
        }
    }

    pub(super) fn header(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            kind: SidebarKind::Header,
        }
    }

    pub(super) fn item(text: String, id: String, active: bool, hovered: bool) -> Self {
        Self {
            text,
            kind: SidebarKind::Item {
                id,
                active,
                hovered,
            },
        }
    }
}

/// 侧栏底部固定一行按钮：不随快捷入口一起滚，总是贴着底边
pub(super) struct SidebarFooter {
    pub(super) label: String,
    pub(super) id: String,
    pub(super) hovered: bool,
}

/// 侧栏：底色、分节、当前目录高亮与逐项命中
pub(super) struct Sidebar {
    pub(super) lines: Vec<SidebarLine>,
    pub(super) footer: Option<SidebarFooter>,
    pub(super) theme: Theme,
    /// 侧栏宽度
    pub(super) width: u16,
    /// 侧栏高度：放不下的行先丢，末行画省略号；底栏按钮占最后一行
    pub(super) height: u16,
}

impl Sidebar {
    pub(super) fn body_node(&self) -> Node<'static> {
        let width = self.width;
        let height = self.height;
        if width == 0 || height == 0 {
            return Node::Empty;
        }
        let theme = self.theme;
        let divider_x = width.saturating_sub(1);
        let content_x = 1;
        let content_w = width.saturating_sub(2);
        let footer_h = u16::from(self.footer.is_some());
        let content_h = height.saturating_sub(footer_h);
        let room = usize::from(content_h);
        let truncated = self.lines.len() > room;
        let take = if truncated {
            room.saturating_sub(1)
        } else {
            room
        };
        let mut layers = vec![node::fill(
            Rect::new(0, 0, width, height),
            theme.surface_muted(),
        )];
        // 右侧分隔列：整列一根 `│`
        let mut divider = String::new();
        for row in 0..height {
            if row > 0 {
                divider.push('\n');
            }
            divider.push('│');
        }
        layers.push(node::text(
            Rect::new(divider_x, 0, 1, height),
            TextNode::styled(divider, theme.border()).wrap(WrapMode::NoWrap),
        ));
        for (offset, line) in self.lines.iter().take(take).enumerate() {
            let y = u16::try_from(offset).unwrap_or(u16::MAX);
            match &line.kind {
                SidebarKind::Blank => {}
                SidebarKind::Header => {
                    layers.push(node::text(
                        Rect::new(content_x, y, content_w, 1),
                        TextNode::styled(fit(&line.text, content_w), theme.dim())
                            .wrap(WrapMode::NoWrap),
                    ));
                }
                SidebarKind::Item {
                    id,
                    active,
                    hovered,
                } => {
                    let row = Rect::new(0, y, width.saturating_sub(1), 1);
                    if *active {
                        layers.push(node::fill(row, theme.accent_soft()));
                    } else if *hovered {
                        layers.push(node::fill(row, theme.hover()));
                    }
                    let style = if *active {
                        theme.accent_bold()
                    } else {
                        theme.body()
                    };
                    layers.push(node::text(
                        Rect::new(content_x, y, content_w, 1),
                        TextNode::styled(fit(&line.text, content_w), style).wrap(WrapMode::NoWrap),
                    ));
                    layers.push(node::hit(row, id.clone()));
                }
            }
        }
        if truncated && room > 0 {
            let y = content_h.saturating_sub(1);
            layers.push(node::text(
                Rect::new(content_x, y, content_w, 1),
                TextNode::styled("…", theme.dim()).wrap(WrapMode::NoWrap),
            ));
        }
        if let Some(footer) = &self.footer {
            let y = height.saturating_sub(1);
            let row = Rect::new(0, y, width.saturating_sub(1), 1);
            if footer.hovered {
                layers.push(node::fill(row, theme.hover()));
            }
            layers.push(node::text(
                Rect::new(content_x, y, content_w, 1),
                TextNode::styled(fit(&footer.label, content_w), theme.dim()).wrap(WrapMode::NoWrap),
            ));
            layers.push(node::hit(row, footer.id.clone()));
        }
        node::layers(layers)
    }
}

fn breadcrumb_sep() -> &'static str {
    " › "
}

/// 面包屑：每段是一个按钮，悬停铺底，点哪段跳到哪段
pub(super) struct Breadcrumb {
    pub(super) crumbs: Vec<Crumb>,
    pub(super) hover: Option<String>,
    pub(super) theme: Theme,
    /// 导航栏给面包屑的宽度
    pub(super) width: u16,
}

impl Breadcrumb {
    pub(super) fn body_node(&self) -> Node<'static> {
        let width = self.width;
        if width == 0 || self.crumbs.is_empty() {
            return Node::Empty;
        }
        let theme = self.theme;
        let sep = breadcrumb_sep();
        let sep_w = text::width(sep);
        let widths: Vec<u16> = self
            .crumbs
            .iter()
            .map(|crumb| text::width(&crumb.label))
            .collect();
        let suffix = |start: usize| {
            let mut width = 0u16;
            for (index, part) in widths.iter().enumerate().skip(start) {
                if index > start {
                    width = width.saturating_add(sep_w);
                }
                width = width.saturating_add(*part);
            }
            width
        };
        // 放不下时从头部丢段，留下靠近当前目录的几段
        let prefix_w = 1u16.saturating_add(sep_w);
        let mut start = 0;
        while start + 1 < self.crumbs.len() {
            let extra = if start > 0 { prefix_w } else { 0 };
            if suffix(start).saturating_add(extra) <= width {
                break;
            }
            start += 1;
        }
        if start > 0 && prefix_w >= width {
            return node::text(
                Rect::new(0, 0, width, 1),
                TextNode::styled(text::ELLIPSIS, theme.dim()).wrap(WrapMode::NoWrap),
            );
        }

        let mut layers = Vec::new();
        let mut x = 0u16;
        if start > 0 {
            layers.push(node::text(
                Rect::new(x, 0, 1, 1),
                TextNode::styled(text::ELLIPSIS, theme.dim()).wrap(WrapMode::NoWrap),
            ));
            x = x.saturating_add(1);
            layers.push(node::text(
                Rect::new(x, 0, sep_w, 1),
                TextNode::styled(sep, theme.dim()).wrap(WrapMode::NoWrap),
            ));
            x = x.saturating_add(sep_w);
        }
        for (index, crumb) in self.crumbs.iter().enumerate().skip(start) {
            if index > start {
                layers.push(node::text(
                    Rect::new(x, 0, sep_w, 1),
                    TextNode::styled(sep, theme.dim()).wrap(WrapMode::NoWrap),
                ));
                x = x.saturating_add(sep_w);
            }
            let room = width.saturating_sub(x);
            if room == 0 {
                break;
            }
            let label = if widths[index] > room {
                text::truncate(&crumb.label, room)
            } else {
                crumb.label.clone()
            };
            let label_w = text::width(&label);
            if label_w == 0 {
                break;
            }
            let button = Rect::new(x, 0, label_w, 1);
            let id = format!("{CRUMB_PREFIX}{index}");
            if self.hover.as_deref() == Some(id.as_str()) {
                layers.push(node::fill(button, theme.hover()));
            }
            let style = if index + 1 == self.crumbs.len() {
                theme.accent_bold()
            } else {
                theme.body()
            };
            layers.push(node::text(
                button,
                TextNode::styled(label, style).wrap(WrapMode::NoWrap),
            ));
            layers.push(node::hit(button, id));
            x = x.saturating_add(label_w);
        }
        node::layers(layers)
    }
}
