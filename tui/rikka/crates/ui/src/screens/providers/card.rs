//! 供应商表单：抬头、连接分区、模型表与动作栏

use tui_render::{
    Align, Constraint, Direction, Node, Rect, StackNode, Style, TextNode, TextPoint, WrapMode,
};

use crate::i18n::{t, tf};
use crate::view::Cx;
use rikka_tui::button::{self, Button, Primary};
use rikka_tui::field::{FieldFrame, FieldSpec, FieldTone};
use rikka_tui::section::{self, Section};
use rikka_tui::{node, text, theme::Theme};

use super::view::centered;
use super::{FieldKey, LABEL_WIDTH, ProvidersView, Row, RowKind, VALUE_X, short_tokens};

pub(super) fn card(
    view: &mut ProvidersView,
    cx: &Cx<'_>,
    width: u16,
    height: u16,
) -> (Node<'static>, Option<TextPoint>) {
    let theme = cx.theme;
    if view.draft.is_none() {
        return (centered(t("providers.empty"), theme.dim()), None);
    }
    // 与会话列表一致：右侧不再套卡片边框，只留左右各一列内边距
    let inner = width.saturating_sub(2);
    let inner_height = height;
    if inner == 0 || inner_height == 0 {
        return (Node::Empty, None);
    }

    let rows = view.rows.clone();
    let fields: Vec<(usize, Row)> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| matches!(row.kind, RowKind::Field(_)))
        .map(|(index, row)| (index, row.clone()))
        .collect();
    let models: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| matches!(row.kind, RowKind::ProviderModel(_)))
        .map(|(index, _)| index)
        .collect();
    let tools: Vec<(usize, Row)> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| matches!(row.kind, RowKind::AddModel | RowKind::FetchModels))
        .map(|(index, row)| (index, row.clone()))
        .collect();
    let save_at = rows.iter().position(|row| row.kind == RowKind::Save);

    let tool_rows = u16::from(!tools.is_empty());
    let fixed = 8u16
        .saturating_add(fields.len() as u16)
        .saturating_add(tool_rows);
    let table_space = inner_height.saturating_sub(fixed);
    let total = models.len() as u16;
    let (visible, overflow) = if total == 0 {
        (1u16, false)
    } else if total <= table_space {
        (total, false)
    } else {
        (table_space.saturating_sub(1), true)
    };

    let selected_model = match rows.get(view.selected).map(|row| &row.kind) {
        Some(RowKind::ProviderModel(index)) => Some(*index as u16),
        _ => None,
    };
    let mut start = view.scroll.min(total.saturating_sub(visible));
    if let Some(index) = selected_model {
        start = start.min(index);
        if index >= start.saturating_add(visible) {
            start = index.saturating_add(1).saturating_sub(visible);
        }
        start = start.min(total.saturating_sub(visible));
    }
    view.scroll = start;

    let mut caret = None;
    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(Constraint::Length(1), title_row(view, cx, inner));
    stack = stack.child(Constraint::Length(1), subtitle_row(view, inner, theme));
    stack = stack.child(
        Constraint::Length(1),
        section::head(Section::new(
            t("providers.section.connection"),
            theme.dim().bold(),
            theme.border(),
        )),
    );

    for (index, row) in &fields {
        let RowKind::Field(key) = row.kind else {
            continue;
        };
        let (row_node, point) = field_row(view, inner, *index, key, &row.label, theme);
        if point.is_some() {
            caret = point;
        }
        stack = stack.child(Constraint::Length(1), row_node);
    }

    let model_count = view
        .draft
        .as_ref()
        .map_or(0, |draft| draft.spec.models.len());
    stack = stack.child(
        Constraint::Length(1),
        section::head(
            Section::new(t("providers.models"), theme.dim().bold(), theme.border())
                .count(model_count, theme.faint()),
        ),
    );
    stack = stack.child(Constraint::Length(1), table_header(inner, theme));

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
        let end = (start + visible).min(total);
        for index in start..end {
            stack = stack.child(
                Constraint::Length(1),
                model_row(view, inner, models[index as usize], index as usize, theme),
            );
        }
        if overflow {
            let more = total - end;
            stack = stack.child(
                Constraint::Length(1),
                Node::Text(
                    TextNode::styled(
                        text::truncate(
                            &format!(
                                "↓ {}",
                                tf("providers.models_more", &[("count", &more.to_string())])
                            ),
                            inner,
                        ),
                        theme.faint(),
                    )
                    .wrap(WrapMode::NoWrap),
                ),
            );
        }
    }

    if !tools.is_empty() {
        stack = stack.child(Constraint::Length(1), tool_row(view, cx, &tools, theme));
    }
    stack = stack.child(Constraint::Fill(1), Node::Empty);
    stack = stack.child(Constraint::Length(1), section::line(theme.border()));
    stack = stack.child(Constraint::Length(1), action_bar(view, cx, save_at, theme));

    let body = Node::Stack(
        StackNode::new(Direction::Horizontal)
            .child(Constraint::Length(1), Node::Empty)
            .child(Constraint::Fill(1), Node::Stack(stack))
            .child(Constraint::Length(1), Node::Empty),
    );
    (body, caret)
}

fn title_row(view: &ProvidersView, cx: &Cx<'_>, inner: u16) -> Node<'static> {
    let theme = cx.theme;
    let back = view.narrow && view.narrow_detail;
    let name_x = if back { 2 } else { 0 };
    let dirty = if view.dirty {
        format!("● {}", t("providers.unsaved"))
    } else {
        String::new()
    };
    let dirty_width = if dirty.is_empty() {
        0
    } else {
        text::width(&dirty)
            .saturating_add(1)
            .min(inner.saturating_sub(name_x + 8))
    };
    let name_width = inner.saturating_sub(name_x).saturating_sub(dirty_width);

    let mut layers = Vec::new();
    if back {
        layers.push(node::hit(Rect::new(0, 0, 2, 1), "providers:back"));
        layers.push(node::text(
            Rect::new(0, 0, 2, 1),
            TextNode::styled("‹ ", theme.accent()).wrap(WrapMode::NoWrap),
        ));
    }
    layers.push(node::text(
        Rect::new(name_x, 0, name_width, 1),
        TextNode::styled(
            text::truncate(&view.provider_name(), name_width),
            theme.accent_bold(),
        )
        .wrap(WrapMode::NoWrap),
    ));
    if dirty_width > 0 {
        layers.push(node::text(
            Rect::new(inner.saturating_sub(dirty_width), 0, dirty_width, 1),
            TextNode::styled(text::truncate(&dirty, dirty_width), theme.warning())
                .wrap(WrapMode::NoWrap)
                .align(Align::Right),
        ));
    }
    node::layers(layers)
}

fn subtitle_row(view: &ProvidersView, inner: u16, theme: Theme) -> Node<'static> {
    let id = view
        .draft
        .as_ref()
        .map(|draft| draft.spec.id.trim().to_owned())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| format!("— {}", t("providers.unset")));
    let count = view
        .draft
        .as_ref()
        .map_or(0, |draft| draft.spec.models.len())
        .to_string();
    let label = format!(
        "ID {id} · {}",
        tf("providers.model_total", &[("count", &count)])
    );
    Node::Text(
        TextNode::styled(text::truncate(&label, inner), theme.faint()).wrap(WrapMode::NoWrap),
    )
}

fn field_row(
    view: &mut ProvidersView,
    inner: u16,
    index: usize,
    key: FieldKey,
    label: &str,
    theme: Theme,
) -> (Node<'static>, Option<TextPoint>) {
    let active = view.focus == super::Focus::Card && view.selected == index;
    let editing = view.editing_on(RowKind::Field(key), index);
    let readonly = view.readonly(key);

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

    let marker = field_marker(view, key, theme);
    let marker_width = marker
        .as_ref()
        .map_or(0, |(label, _)| text::width(label) + 1);
    let value_width = inner
        .saturating_sub(VALUE_X)
        .saturating_sub(marker_width)
        .max(1);

    // 值区单独一层命中：编辑中只有输入框本身保持聚焦，标签与行内空白都算点外面
    layers.push(node::hit(
        Rect::new(VALUE_X, 0, value_width, 1),
        format!("providers:form:{index}:value"),
    ));

    let mut caret = None;
    if editing {
        if let Some(edit) = view.editing.as_mut() {
            let placeholder = if key == FieldKey::ApiKey {
                if view.draft.as_ref().is_some_and(|draft| draft.spec.has_key) {
                    t("providers.key_keep")
                } else {
                    t("providers.key_placeholder")
                }
            } else {
                ""
            };
            let spec = FieldSpec {
                region: super::EDIT_REGION,
                prefix: "",
                tag: None,
                placeholder,
                lines: rikka_tui::editor::LineMode::Single,
                frame: FieldFrame::Bare,
                tone: FieldTone::Accent,
                mask: edit.masked,
                icon: None,
            };
            let field = spec.view(&edit.editor, tui_render::Size::new(value_width, 1), &theme);
            view.field_window = field.window();
            caret = Some(field.caret);
            layers.push(Node::Area {
                rect: Rect::new(VALUE_X, 0, value_width, 1),
                child: Box::new(field.node),
            });
        }
    } else {
        let (value, style) = field_value(view, key, readonly, theme);
        layers.push(node::text(
            Rect::new(VALUE_X, 0, value_width, 1),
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

fn field_value(
    view: &ProvidersView,
    key: FieldKey,
    readonly: bool,
    theme: Theme,
) -> (String, Style) {
    let raw = view.provider_value(key);
    if key == FieldKey::ApiKey && !raw.is_empty() {
        return (raw, theme.body());
    }
    if raw.trim().is_empty() {
        return (format!("— {}", t("providers.unset")), theme.faint());
    }
    if readonly {
        (raw, theme.dim())
    } else {
        (raw, theme.body())
    }
}

/// 密钥行右端只留已存状态：新填未存的值不挂标签，编辑由点击或回车发起
fn field_marker(view: &ProvidersView, key: FieldKey, theme: Theme) -> Option<(String, Style)> {
    if key != FieldKey::ApiKey {
        return None;
    }
    let draft = view.draft.as_ref()?;
    if !draft.api_key.is_empty() {
        return None;
    }
    if draft.spec.has_key {
        return Some((t("providers.key_saved").to_owned(), theme.success()));
    }
    None
}

/// 模型表：名称、ID、上下文、输出、图像；宽度不够先丢 ID 再丢输出
struct Columns {
    name: u16,
    id: u16,
    context: u16,
    output: u16,
    image: u16,
}

const GAP: u16 = 2;
const CONTEXT_W: u16 = 6;
const OUTPUT_W: u16 = 6;
const IMAGE_W: u16 = 4;

fn columns(inner: u16) -> Columns {
    // 先丢 ID 再丢输出，最后才截名称；每列之间各留一个空隙
    let (id, output) = if inner >= 53 {
        (18, OUTPUT_W)
    } else if inner >= 33 {
        (0, OUTPUT_W)
    } else {
        (0, 0)
    };
    let gaps = 2 + u16::from(id > 0) + u16::from(output > 0);
    let fixed = GAP * gaps + id + CONTEXT_W + output + IMAGE_W;
    Columns {
        name: inner.saturating_sub(fixed).max(4),
        id,
        context: CONTEXT_W,
        output,
        image: IMAGE_W,
    }
}

fn table_header(inner: u16, theme: Theme) -> Node<'static> {
    let cols = columns(inner);
    let style = theme.faint();
    let mut layers = Vec::new();
    let mut x = 0;
    layers.push(cell(x, cols.name, t("providers.table_model"), style, false));
    x += cols.name + GAP;
    if cols.id > 0 {
        layers.push(cell(x, cols.id, t("providers.table_id"), style, false));
        x += cols.id + GAP;
    }
    layers.push(cell(
        x,
        cols.context,
        t("providers.table_context"),
        style,
        true,
    ));
    x += cols.context + GAP;
    if cols.output > 0 {
        layers.push(cell(
            x,
            cols.output,
            t("providers.table_output"),
            style,
            true,
        ));
        x += cols.output + GAP;
    }
    layers.push(cell(x, cols.image, t("providers.table_image"), style, true));
    node::layers(layers)
}

fn model_row(
    view: &ProvidersView,
    inner: u16,
    row_index: usize,
    model_index: usize,
    theme: Theme,
) -> Node<'static> {
    let cols = columns(inner);
    let Some(model) = view
        .draft
        .as_ref()
        .and_then(|draft| draft.spec.models.get(model_index))
    else {
        return Node::Empty;
    };
    let active = view.focus != super::Focus::List && view.selected == row_index;
    let mut layers = Vec::new();
    if active {
        layers.push(node::fill(Rect::new(0, 0, inner, 1), theme.accent_soft()));
    }
    layers.push(node::hit(
        Rect::new(0, 0, inner, 1),
        format!("providers:form:{row_index}"),
    ));
    let name = super::model_name(model);
    let mut x = 0;
    layers.push(cell(
        x,
        cols.name,
        &name,
        if active {
            theme.body().bold()
        } else {
            theme.body()
        },
        false,
    ));
    x += cols.name + GAP;
    if cols.id > 0 {
        let id = if model.id == name {
            ""
        } else {
            model.id.as_str()
        };
        layers.push(cell(x, cols.id, id, theme.faint(), false));
        x += cols.id + GAP;
    }
    let context = model
        .context_window
        .map(short_tokens)
        .unwrap_or_else(|| "—".to_owned());
    layers.push(cell(x, cols.context, &context, theme.dim(), true));
    x += cols.context + GAP;
    if cols.output > 0 {
        let output = model
            .max_output_tokens
            .map(short_tokens)
            .unwrap_or_else(|| "—".to_owned());
        layers.push(cell(x, cols.output, &output, theme.dim(), true));
        x += cols.output + GAP;
    }
    let image = model.input.iter().any(|kind| kind == "image");
    layers.push(cell(
        x,
        cols.image,
        if image { "✓" } else { "—" },
        if image {
            theme.success()
        } else {
            theme.faint()
        },
        true,
    ));
    node::layers(layers)
}

fn cell(x: u16, width: u16, label: &str, style: Style, right: bool) -> Node<'static> {
    let text = text::truncate(label, width);
    let mut node = TextNode::styled(text, style).wrap(WrapMode::NoWrap);
    if right {
        node = node.align(Align::Right);
    }
    node::text(Rect::new(x, 0, width, 1), node)
}

fn tool_row(
    view: &ProvidersView,
    cx: &Cx<'_>,
    tools: &[(usize, Row)],
    theme: Theme,
) -> Node<'static> {
    let mut stack = StackNode::new(Direction::Horizontal);
    let mut first = true;
    for (index, row) in tools {
        let active = view.focus == super::Focus::Card && view.selected == *index;
        let (id, label) = match row.kind {
            RowKind::AddModel => ("providers:add", format!("＋ {}", t("providers.add_model"))),
            RowKind::FetchModels => (
                "providers:fetch",
                format!("↻ {}", t("providers.fetch_models")),
            ),
            _ => continue,
        };
        let style = if active {
            theme.accent_bold()
        } else {
            theme.accent()
        };
        let hover = if active { Some(id) } else { cx.hover };
        let button = Button::new(id, label, style);
        if !first {
            stack = stack.child(Constraint::Length(3), Node::Empty);
        }
        first = false;
        stack = stack.child(
            Constraint::Length(button.width()),
            button::node(button, Align::Left, hover, theme),
        );
    }
    Node::Stack(stack)
}

fn action_bar(
    view: &ProvidersView,
    cx: &Cx<'_>,
    save_at: Option<usize>,
    theme: Theme,
) -> Node<'static> {
    let save_active =
        save_at.is_some_and(|index| view.focus == super::Focus::Actions && view.selected == index);

    let save = Primary::new(
        "providers:save",
        format!("↵ {}", t("providers.save")),
        Style::new().bg(theme.accent),
        Style::new().fg(theme.background).bold(),
    )
    .hover_fill(Style::new().bg(theme.solid_hover(theme.accent)));
    let save_width = save.width();
    let discard = Button::new(
        "providers:discard",
        format!("Esc {}", t("providers.discard")),
        theme.faint(),
    );

    let mut row = StackNode::new(Direction::Horizontal);
    if view.dirty {
        row = row.child(
            Constraint::Length(discard.width()),
            button::node(discard, Align::Left, cx.hover, theme),
        );
    }
    row = row.child(Constraint::Fill(1), Node::Empty);
    if save_at.is_some() {
        let hover = if save_active {
            Some("providers:save")
        } else {
            cx.hover
        };
        row = row.child(Constraint::Length(save_width), button::primary(save, hover));
    }
    Node::Stack(row)
}
