//! 左列表与仅模型模式的列表：两行条目、选中整块、顶部的入口

use tui_render::{Constraint, Direction, Node, Rect, StackNode, Style, TextNode, WrapMode};

use crate::i18n::t;
use crate::view::Cx;
use rikka_tui::entry::TwoLine;
use rikka_tui::{node, text, theme::Theme};

use super::view::centered;
use super::{ProvidersView, model_meta, model_name, provider_meta};

pub(super) fn providers(
    view: &mut ProvidersView,
    cx: &Cx<'_>,
    width: u16,
    height: u16,
) -> Node<'static> {
    let theme = cx.theme;
    let create = view
        .provider_support()
        .is_some_and(|support| support.create);
    let area = height.saturating_sub(1).saturating_sub(u16::from(create));
    let visible = (area / 2).max(1) as usize;

    let mut stack = StackNode::new(Direction::Vertical);
    let title_style = if view.focus == super::Focus::List {
        theme.accent_bold()
    } else {
        theme.dim()
    };
    stack = stack.child(
        Constraint::Length(1),
        list_title(t("providers.count"), width, title_style),
    );
    if create {
        stack = stack.child(
            Constraint::Length(1),
            entry_row(
                width,
                &format!("＋ {}", t("providers.new")),
                theme.accent(),
                "providers:new",
                cx.hover == Some("providers:new"),
                theme,
            ),
        );
    }
    if view.providers.is_empty() {
        stack = stack.child(
            Constraint::Fill(1),
            centered(t("providers.empty"), theme.dim()),
        );
    } else {
        let selected = view.provider_cursor.selected();
        view.provider_cursor.set_visible(visible);
        let start = view.provider_cursor.start(view.providers.len());
        let mut drawn = 0;
        for (index, provider) in view.providers.iter().enumerate().skip(start) {
            if drawn >= visible {
                break;
            }
            let name = if provider.label.is_empty() {
                provider.id.clone()
            } else {
                provider.label.clone()
            };
            let hovered = view.provider_cursor.hover() == Some(index);
            stack = stack.child(
                Constraint::Length(2),
                item(
                    width,
                    theme,
                    Entry {
                        name: &name,
                        meta: &provider_meta(provider),
                        selected: index == selected,
                        hovered,
                        hit: format!("providers:row:{index}"),
                    },
                ),
            );
            drawn += 1;
        }
        while drawn < visible {
            stack = stack.child(Constraint::Length(2), Node::Empty);
            drawn += 1;
        }
    }
    Node::Stack(stack)
}

pub(super) fn model_list(
    view: &mut ProvidersView,
    cx: &Cx<'_>,
    width: u16,
    height: u16,
) -> Node<'static> {
    let theme = cx.theme;
    let app = cx.app;
    let create = view.model_support().create;
    let area = height.saturating_sub(1).saturating_sub(u16::from(create));
    let visible = (area / 2).max(1) as usize;

    let mut stack = StackNode::new(Direction::Vertical);
    let title_style = if view.focus == super::Focus::List {
        theme.accent_bold()
    } else {
        theme.dim()
    };
    stack = stack.child(
        Constraint::Length(1),
        list_title(t("providers.models"), width, title_style),
    );
    if create {
        stack = stack.child(
            Constraint::Length(1),
            entry_row(
                width,
                &format!("＋ {}", t("providers.add_model")),
                theme.accent(),
                "providers:add",
                cx.hover == Some("providers:add"),
                theme,
            ),
        );
    }
    if app.models.is_empty() {
        stack = stack.child(
            Constraint::Fill(1),
            centered(t("providers.empty_models"), theme.dim()),
        );
    } else {
        let selected = view.provider_cursor.selected();
        view.provider_cursor.set_visible(visible);
        let start = view.provider_cursor.start(app.models.len());
        let mut drawn = 0;
        for (index, model) in app.models.iter().enumerate().skip(start) {
            if drawn >= visible {
                break;
            }
            let hovered = view.provider_cursor.hover() == Some(index);
            stack = stack.child(
                Constraint::Length(2),
                item(
                    width,
                    theme,
                    Entry {
                        name: &model_name(model),
                        meta: &model_meta(model),
                        selected: index == selected,
                        hovered,
                        hit: format!("providers:global:{index}"),
                    },
                ),
            );
            drawn += 1;
        }
        while drawn < visible {
            stack = stack.child(Constraint::Length(2), Node::Empty);
            drawn += 1;
        }
    }
    Node::Stack(stack)
}

fn list_title(label: &str, width: u16, style: Style) -> Node<'static> {
    Node::Text(TextNode::styled(text::truncate(label, width), style).wrap(WrapMode::NoWrap))
}

/// 两行条目的一份状态：名称、元信息、选中/焦点/悬停与命中 id
struct Entry<'a> {
    name: &'a str,
    meta: &'a str,
    selected: bool,
    hovered: bool,
    hit: String,
}

/// 两行一条：名称、元信息；选中两行整块，行首一条竖条
fn item(width: u16, theme: Theme, entry: Entry<'_>) -> Node<'static> {
    TwoLine {
        hit: &entry.hit,
        title: entry.name,
        subtitle: entry.meta,
        marker: if entry.selected { "▌" } else { "" },
        trailing: "",
        fill: if entry.selected {
            Some(theme.accent_soft())
        } else if entry.hovered {
            Some(theme.hover())
        } else {
            None
        },
        title_style: if entry.selected {
            theme.accent_bold()
        } else if entry.hovered {
            theme.body()
        } else {
            theme.dim()
        },
        subtitle_style: if entry.selected {
            theme.dim()
        } else {
            theme.faint()
        },
        trailing_style: theme.faint(),
        marker_style: theme.accent(),
    }
    .node(Rect::new(0, 0, width, 2))
}

/// 列表顶部的入口：与列表首行同一基线，不参与选中
fn entry_row(
    width: u16,
    label: &str,
    style: Style,
    hit: &'static str,
    hovered: bool,
    theme: Theme,
) -> Node<'static> {
    let mut layers = Vec::new();
    if hovered {
        layers.push(node::fill(Rect::new(0, 0, width, 1), theme.hover()));
    }
    layers.push(node::hit(Rect::new(0, 0, width, 1), hit));
    layers.push(Node::Text(
        TextNode::styled(text::truncate(label, width), style).wrap(WrapMode::NoWrap),
    ));
    node::layers(layers)
}
