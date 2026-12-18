//! 供应商管理屏的版面：页眉、左列表与右卡片、窄屏两级、浮层叠放

use tui_render::{
    Align, BlockNode, Constraint, Direction, Node, Rect, StackNode, TextCache, TextNode, WrapMode,
};

use crate::i18n::t;
use crate::layout::content_rect;
use crate::view::{Cx, Surface};
use rikka_tui::button::{self, Button};
use rikka_tui::{node, section, theme::Theme};

use super::{Focus, LIST_GAP, ProvidersView, RowKind, card, list, panels};

/// 页眉两行（面包屑与分隔线）加底栏一行
const CHROME_ROWS: u16 = 3;

pub(super) fn render_providers(
    view: &mut ProvidersView,
    cx: &Cx<'_>,
    area: Rect,
    _cache: &mut TextCache,
) -> Surface {
    let content = content_rect(area.width, area.height);
    let theme = cx.theme;
    let width = content.width;
    let height = content.height;
    let mut caret = None;

    let body_height = height.saturating_sub(CHROME_ROWS);
    let body = if view.support.is_none() && view.error.is_none() {
        centered(t("providers.loading"), theme.dim())
    } else if view.support.is_none() {
        let message = view.error.as_deref().unwrap_or(t("providers.unsupported"));
        centered(
            &format!("{} · {}", message, t("providers.esc_back")),
            theme.warning(),
        )
    } else if view.models_only() {
        list_hit(
            list::model_list(view, cx, width, body_height),
            width,
            body_height,
        )
    } else if view.narrow {
        if view.narrow_detail {
            let (node, point) = card::card(view, cx, width, body_height);
            caret = point.filter(|_| view.focus == Focus::Card);
            node
        } else {
            list_hit(
                list::providers(view, cx, width, body_height),
                width,
                body_height,
            )
        }
    } else {
        let list_width = (width.saturating_mul(28) / 100)
            .clamp(22, 34)
            .min(width.saturating_sub(40));
        let card_width = width.saturating_sub(list_width + LIST_GAP);
        let (card, point) = card::card(view, cx, card_width, body_height);
        caret = point.filter(|_| view.focus == Focus::Card);
        let mut body = StackNode::new(Direction::Horizontal);
        let list = list::providers(view, cx, list_width, body_height);
        body = body.child(
            Constraint::Length(list_width),
            node::layers(vec![
                node::fill(
                    Rect::new(0, 0, list_width, body_height),
                    theme.surface_muted(),
                ),
                node::hit(Rect::new(0, 0, list_width, body_height), "providers-list"),
                list,
            ]),
        );
        body = body.child(Constraint::Length(1), rail_rule(body_height, theme));
        body = body.child(Constraint::Length(1), Node::Empty);
        body = body.child(Constraint::Fill(1), card);
        Node::Stack(body)
    };

    let mut root = StackNode::new(Direction::Vertical);
    root = root.child(Constraint::Length(2), header(view, theme));
    root = root.child(Constraint::Fill(1), body);
    root = root.child(Constraint::Length(1), footer(view, cx, width, theme));

    let base = Node::Block(BlockNode::new().style(theme.surface()).child(Node::Area {
        rect: content,
        child: Box::new(Node::Stack(root)),
    }));
    let mut root = base;
    if let Some((overlay, point)) = panels::render(view, cx, width, height) {
        caret = point;
        root = node::layers(vec![
            root,
            Node::Area {
                rect: content,
                child: Box::new(overlay),
            },
        ]);
    }

    Surface {
        root,
        content: content.offset(area.x, 0),
        input: content.offset(area.x, 0),
        status: false,
        host: None,
        slots: Vec::new(),
        caret,
        cursor: tui_render::CursorShape::Bar,
        popup_caret: false,
        suppress_caret: false,
        notify_rows: content.height.saturating_sub(1),
    }
}

fn list_hit(list: Node<'static>, width: u16, height: u16) -> Node<'static> {
    node::layers(vec![
        node::hit(Rect::new(0, 0, width, height), "providers-list"),
        list,
    ])
}

fn rail_rule(height: u16, theme: Theme) -> Node<'static> {
    let mut rule = String::new();
    for row in 0..height {
        if row > 0 {
            rule.push('\n');
        }
        rule.push('│');
    }
    Node::Text(TextNode::styled(rule, theme.border()).wrap(WrapMode::NoWrap))
}

fn header(view: &ProvidersView, theme: Theme) -> Node<'static> {
    let title = if view.models_only() {
        t("providers.models_title")
    } else {
        t("providers.title")
    };
    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(
        Constraint::Length(1),
        Node::Text(TextNode::styled(title, theme.accent_bold()).wrap(WrapMode::NoWrap)),
    );
    stack = stack.child(Constraint::Length(1), section::line(theme.border()));
    Node::Stack(stack)
}

fn footer(view: &ProvidersView, cx: &Cx<'_>, width: u16, theme: Theme) -> Node<'static> {
    if let Some(error) = &view.error {
        return Node::Text(
            TextNode::styled(rikka_tui::text::truncate(error, width), theme.error())
                .wrap(WrapMode::NoWrap),
        );
    }
    let items = button::fit(hint_parts(view, theme), width);
    button::row_node(items, cx.hover, theme, !cx.focused)
}

fn hint_parts(view: &ProvidersView, theme: Theme) -> Vec<button::Item<'static>> {
    let mut items = Vec::new();
    if view.narrow {
        if create_supported(view) {
            items.push(hint("new", format!("n {}", t("providers.new")), theme));
        }
        items.push(hint("back", t("providers.esc_back"), theme));
        return items;
    }

    if !view.models_only() {
        items.push(button::Item::label(format!(
            "←→ {}",
            t("shortcut.provider")
        )));
    }
    items.push(hint(
        "focus",
        format!("Tab {}", t("providers.tab_focus")),
        theme,
    ));
    if view.focus == Focus::List {
        if create_supported(view) {
            items.push(hint("new", format!("n {}", t("providers.new")), theme));
        }
        if view.can_remove() {
            items.push(hint(
                "remove",
                format!("d {}", t("providers.remove")),
                theme,
            ));
        }
    }
    if view.focus == Focus::Card || view.models_only() {
        if view.has_row(RowKind::AddModel) {
            items.push(hint(
                "add",
                format!("a {}", t("providers.add_model")),
                theme,
            ));
        }
        if view.has_row(RowKind::FetchModels) {
            items.push(hint(
                "fetch",
                format!("r {}", t("providers.fetch_models")),
                theme,
            ));
        }
    }
    if view.can_save() {
        items.push(hint(
            "save",
            format!("Ctrl+S {}", t("providers.save")),
            theme,
        ));
    }
    items.push(hint("back", t("providers.esc_back"), theme));
    items
}

fn create_supported(view: &ProvidersView) -> bool {
    view.provider_support()
        .is_some_and(|support| support.create)
        && !view.models_only()
}

fn hint(name: &str, text: impl Into<String>, theme: Theme) -> button::Item<'static> {
    let id = match name {
        "new" => "hint:providers:new",
        "focus" => "hint:providers:focus",
        "add" => "hint:providers:add",
        "fetch" => "hint:providers:fetch",
        "remove" => "hint:providers:remove",
        "save" => "hint:providers:save",
        "back" => "hint:providers:back",
        _ => "hint:providers:back",
    };
    button::Item::button(Button::new(id, text, theme.dim()))
}

pub(super) fn centered(label: &str, style: tui_render::Style) -> Node<'static> {
    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(Constraint::Fill(1), Node::Empty);
    stack = stack.child(
        Constraint::Length(1),
        Node::Text(
            TextNode::styled(label.to_owned(), style)
                .wrap(WrapMode::NoWrap)
                .align(Align::Center),
        ),
    );
    stack = stack.child(Constraint::Fill(1), Node::Empty);
    Node::Stack(stack)
}
