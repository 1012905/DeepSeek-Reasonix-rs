//! 屏内浮层：拉取模型、编辑模型与确认框，共用窗口外壳

use tui_render::{
    Align, Constraint, Direction, Node, Rect, StackNode, TextNode, TextPoint, WrapMode,
};

use crate::i18n::{t, tf};
use crate::view::Cx;
use rikka_tui::button::{Item, Primary};
use rikka_tui::entry::{Choice, Tick};
use rikka_tui::field::{FieldFrame, FieldSpec, FieldTone};
use rikka_tui::surface::{Footer, PanelShield, Shell, Title, shell};
use rikka_tui::{node, text, theme::Theme};

use super::{LABEL_WIDTH, ModelKey, ProvidersView, RowKind, short_tokens};

pub(super) fn render(
    view: &mut ProvidersView,
    cx: &Cx<'_>,
    width: u16,
    height: u16,
) -> Option<(Node<'static>, Option<TextPoint>)> {
    if view.confirm.is_some() {
        return Some((confirm_panel(view, cx, width, height), None));
    }
    if view.probe.is_some() {
        return Some(probe_panel(view, cx, width, height));
    }
    if view.model.is_some() {
        return Some(model_panel(view, cx, width, height));
    }
    None
}

/// 居中矩形：夹在内容区里，四周至少留一列
fn centered_rect(width: u16, height: u16, panel_width: u16, panel_height: u16) -> Rect {
    let w = panel_width.min(width).max(1);
    let h = panel_height.min(height).max(1);
    Rect::new(
        width.saturating_sub(w) / 2,
        height.saturating_sub(h) / 2,
        w,
        h,
    )
}

/// 遮住整块内容区再落面板：面板之外既不可选也不可点
fn overlay(rect: Rect, spec: Shell, theme: &Theme, body: Node<'static>) -> Node<'static> {
    node::layers(vec![
        Node::Custom(Box::new(PanelShield("providers:panel"))),
        shell(rect, spec, theme, body),
    ])
}

fn confirm_panel(view: &ProvidersView, cx: &Cx<'_>, width: u16, height: u16) -> Node<'static> {
    let theme = cx.theme;
    let message = match view.confirm {
        Some(super::Confirm::Save) => t("providers.confirm_save"),
        Some(super::Confirm::Remove) => t("providers.confirm_remove"),
        None => "",
    };
    let rect = centered_rect(width, height, 60, 6);
    let body = TextNode::styled(
        text::truncate(message, rect.width.saturating_sub(4)),
        theme.body(),
    )
    .wrap(WrapMode::NoWrap);
    let footer = Footer::hints(vec![Item::label(format!("Esc {}", t("shortcut.cancel")))]).primary(
        Primary::solid("providers:confirm", t("providers.continue"), &theme),
    );
    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(Constraint::Length(1), Node::Empty);
    stack = stack.child(Constraint::Length(1), Node::Text(body));
    let spec = Shell::new(theme.warning())
        .title(Title::new(t("providers.count")))
        .footer(footer)
        .hover(cx.hover);
    overlay(rect, spec, &theme, Node::Stack(stack))
}

fn probe_panel(
    view: &mut ProvidersView,
    cx: &Cx<'_>,
    width: u16,
    height: u16,
) -> (Node<'static>, Option<TextPoint>) {
    let theme = cx.theme;
    let Some(probe) = &view.probe else {
        return (Node::Empty, None);
    };
    let total = probe.result.models.len();
    let body_height = (total.max(1) as u16).min(height.saturating_sub(4));
    let rect = centered_rect(width, height, 88, body_height + 4);
    let inner = rect.width.saturating_sub(4);
    let visible = rect.height.saturating_sub(4) as usize;

    let mut start = view
        .panel_selected
        .saturating_sub(visible.saturating_sub(1));
    start = start.min(total.saturating_sub(visible));

    let mut stack = StackNode::new(Direction::Vertical);
    if total == 0 {
        stack = stack.child(
            Constraint::Length(1),
            Node::Text(
                TextNode::styled(
                    text::truncate(t("providers.no_models"), inner),
                    theme.faint(),
                )
                .wrap(WrapMode::NoWrap),
            ),
        );
    } else {
        for index in start..(start + visible).min(total) {
            stack = stack.child(
                Constraint::Length(1),
                probe_row(view, cx, inner, index, theme),
            );
        }
    }
    let selected = view.probe.as_ref().map_or(0, |probe| probe.selected.len());
    let footer = Footer::hints(vec![
        Item::label(t("providers.toggle")),
        Item::label(format!("a {}", t("providers.select_all"))),
    ])
    .primary(Primary::solid(
        "providers:probe:apply",
        tf("providers.joined", &[("count", &selected.to_string())]),
        &theme,
    ));
    let spec = Shell::new(theme.overlay_border())
        .title(
            Title::new(t("providers.fetch_models"))
                .meta(format!("{selected}/{total}"))
                .close("providers:panel:close"),
        )
        .footer(footer)
        .hover(cx.hover);
    (overlay(rect, spec, &theme, Node::Stack(stack)), None)
}

fn probe_row(
    view: &ProvidersView,
    cx: &Cx<'_>,
    inner: u16,
    index: usize,
    theme: Theme,
) -> Node<'static> {
    let (label, context, image, checked) = {
        let Some(probe) = &view.probe else {
            return Node::Empty;
        };
        let Some(model) = probe.result.models.get(index) else {
            return Node::Empty;
        };
        (
            super::model_name(model),
            model
                .context_window
                .map(short_tokens)
                .unwrap_or_else(|| "—".to_owned()),
            model.input.iter().any(|kind| kind == "image"),
            probe.selected.contains(&index),
        )
    };
    let hit = format!("providers:probe:{index}");
    let active = view.panel_selected == index;
    let hovered = cx.hover == Some(hit.as_str());
    let fill = if active {
        Some(theme.accent_soft())
    } else if hovered {
        Some(theme.hover())
    } else {
        None
    };
    let row = Choice {
        hit: &hit,
        lead: "",
        label: &label,
        checked,
        tick: Tick::Check,
        description: "",
        description_column: 0,
        trailing: &context,
        mark: if image { "✓" } else { "—" },
        fill,
        lead_style: theme.faint(),
        label_style: if checked { theme.body() } else { theme.dim() },
        tick_style: if checked {
            theme.success()
        } else {
            theme.faint()
        },
        description_style: theme.dim(),
        trailing_style: theme.dim(),
        mark_style: if image {
            theme.success()
        } else {
            theme.faint()
        },
        select: None,
    };
    row.node(Rect::new(0, 0, inner, 1))
}

fn model_panel(
    view: &mut ProvidersView,
    cx: &Cx<'_>,
    width: u16,
    height: u16,
) -> (Node<'static>, Option<TextPoint>) {
    let theme = cx.theme;
    if view.model.is_none() {
        return (Node::Empty, None);
    }
    let rows = view.panel_rows.clone();
    let body_height = (rows.len() as u16).min(height.saturating_sub(4));
    let rect = centered_rect(width, height, 64, body_height + 4);
    let inner = rect.width.saturating_sub(4);

    let mut caret = None;
    let mut stack = StackNode::new(Direction::Vertical);
    for (index, row) in rows.iter().enumerate() {
        if index as u16 >= body_height {
            break;
        }
        match row.kind {
            RowKind::ModelField(ModelKey::Done) => {
                stack = stack.child(Constraint::Length(1), done_row(view, inner, index, theme));
            }
            RowKind::ModelField(key) => {
                let (field, point) = model_field_row(view, inner, index, key, &row.label, theme);
                if point.is_some() {
                    caret = point;
                }
                stack = stack.child(Constraint::Length(1), field);
            }
            _ => {}
        }
    }
    let footer = Footer::hints(vec![Item::label(format!("Tab {}", t("providers.next")))]);
    let spec = Shell::new(theme.overlay_border())
        .title(Title::new(t("providers.models")).close("providers:panel:close"))
        .footer(footer)
        .hover(cx.hover);
    (overlay(rect, spec, &theme, Node::Stack(stack)), caret)
}

fn model_field_row(
    view: &mut ProvidersView,
    inner: u16,
    index: usize,
    key: ModelKey,
    label: &str,
    theme: Theme,
) -> (Node<'static>, Option<TextPoint>) {
    let active = view.panel_selected == index;
    let editing = view.editing_on(RowKind::ModelField(key), index);
    let readonly = key == ModelKey::Id && view.model.as_ref().is_some_and(|model| !model.is_new);

    let mut layers = Vec::new();
    if active {
        layers.push(node::fill(Rect::new(0, 0, inner, 1), theme.accent_soft()));
    }
    layers.push(node::hit(
        Rect::new(0, 0, inner, 1),
        format!("providers:form:{index}"),
    ));
    let label_style = if active {
        theme.accent()
    } else {
        theme.faint()
    };
    layers.push(node::text(
        Rect::new(0, 0, LABEL_WIDTH, 1),
        TextNode::styled(text::truncate(label, LABEL_WIDTH), label_style).wrap(WrapMode::NoWrap),
    ));

    // 图像是开关行：提示空格语义；其余字段单击/回车直接进编辑，不再挂键位提示
    let marker = (active && key == ModelKey::Image)
        .then(|| (t("providers.toggle").to_owned(), theme.accent()));
    let marker_width = marker
        .as_ref()
        .map_or(0, |(label, _)| text::width(label) + 1);
    let value_width = inner
        .saturating_sub(LABEL_WIDTH + 2)
        .saturating_sub(marker_width)
        .max(1);

    // 值区单独一层命中：编辑中只有输入框本身保持聚焦，标签与行内空白都算点外面
    layers.push(node::hit(
        Rect::new(LABEL_WIDTH + 2, 0, value_width, 1),
        format!("providers:form:{index}:value"),
    ));

    let mut caret = None;
    if editing {
        if let Some(edit) = view.editing.as_mut() {
            let spec = FieldSpec {
                region: super::EDIT_REGION,
                prefix: "",
                tag: None,
                placeholder: "",
                lines: rikka_tui::editor::LineMode::Single,
                frame: FieldFrame::Bare,
                tone: FieldTone::Accent,
                mask: false,
                icon: None,
            };
            let field = spec.view(&edit.editor, tui_render::Size::new(value_width, 1), &theme);
            view.field_window = field.window();
            caret = Some(field.caret);
            layers.push(Node::Area {
                rect: Rect::new(LABEL_WIDTH + 2, 0, value_width, 1),
                child: Box::new(field.node),
            });
        }
    } else {
        let raw = view.model_value(key);
        let (value, style) = if raw.trim().is_empty() {
            (format!("— {}", t("providers.unset")), theme.faint())
        } else if readonly {
            (raw, theme.dim())
        } else {
            (raw, theme.body())
        };
        layers.push(node::text(
            Rect::new(LABEL_WIDTH + 2, 0, value_width, 1),
            TextNode::styled(text::truncate(&value, value_width), style).wrap(WrapMode::NoWrap),
        ));
    }
    if let Some((label, style)) = marker {
        let width = text::width(&label);
        layers.push(node::text(
            Rect::new(inner.saturating_sub(width), 0, width, 1),
            TextNode::styled(label, style).wrap(WrapMode::NoWrap),
        ));
    }
    (node::layers(layers), caret)
}

fn done_row(view: &ProvidersView, inner: u16, index: usize, theme: Theme) -> Node<'static> {
    let active = view.panel_selected == index;
    let mut layers = Vec::new();
    if active {
        layers.push(node::fill(Rect::new(0, 0, inner, 1), theme.accent_soft()));
    }
    layers.push(node::hit(
        Rect::new(0, 0, inner, 1),
        format!("providers:form:{index}"),
    ));
    layers.push(node::text(
        Rect::new(0, 0, inner, 1),
        TextNode::styled(t("providers.model_done"), theme.accent_bold())
            .wrap(WrapMode::NoWrap)
            .align(Align::Right),
    ));
    node::layers(layers)
}
