//! 面板版面：外框与标题带、标签页、题面、选项窗（末项是自定义行）与底栏
//!
//! 正文整体左右各缩 [`inset`] 列，分节之间留一行空行；每一帧的分区由
//! `RequestPanel::measure` 定好，这里照着铺满矩形。外框由 `surface::decor` 出，
//! 底边天然贴住内容区末行

use tui_model::RequestKind;
use tui_render::{
    Align, BlockNode, Constraint, Direction, Node, Padding, Rect, Size, StackNode, Style,
    TextCache, TextNode, TextPoint, TextSpan, WrapMode,
};

use super::{
    Answer, Page, PageKind, RequestPanel, answer, inset, prompt_marker, prompt_width, text_width,
};
use crate::i18n::{t, tf};
use rikka_tui::button::{Button, Item, Primary};
use rikka_tui::editor::LineMode;
use rikka_tui::entry::{Choice, Tick};
use rikka_tui::field::{FieldFrame, FieldSpec, FieldTone};
use rikka_tui::node;
use rikka_tui::surface::{Footer, Shell, Title, decor};
use rikka_tui::text;
use rikka_tui::theme::Theme;

/// 说明列至少留给描述的字数；标签再长就自己吃掉这一列
const DESCRIPTION_MIN: u16 = 10;

pub(super) fn compose(
    panel: &mut RequestPanel,
    rect: Rect,
    now_ms: u64,
    theme: &Theme,
    cache: &mut TextCache,
    hover: Option<&str>,
) -> (Node<'static>, Option<TextPoint>) {
    let width = text_width(rect.width);
    let frame = panel.frame;
    let surface = panel.surface();
    let mut flow = 0;
    let mut stack = StackNode::new(Direction::Vertical);
    if frame.pad_top {
        stack = stack.child(Constraint::Length(1), Node::Empty);
    }
    if frame.tabs {
        stack = stack.child(
            Constraint::Length(1),
            tabs(panel, theme, &surface, &mut flow),
        );
    }
    if frame.gap_tabs {
        stack = stack.child(Constraint::Length(1), Node::Empty);
    }
    if frame.prompt_rows > 0 {
        stack = stack.child(
            Constraint::Length(frame.prompt_rows),
            prompt(panel, width, theme, cache, &surface, &mut flow),
        );
    }
    if frame.gap_prompt {
        stack = stack.child(Constraint::Length(1), Node::Empty);
    }
    let mut caret = None;
    if frame.body_rows > 0 {
        match panel.active_page().kind {
            PageKind::Choice { .. } => {
                stack = stack.child(
                    Constraint::Length(frame.body_rows),
                    options(panel, width, theme, &surface, &mut flow, &mut caret),
                );
            }
            PageKind::Text { multiline } => {
                let page = panel.active_page().clone();
                stack = stack.child(
                    Constraint::Length(frame.body_rows),
                    text_page(panel, &page, width, multiline, theme, cache, &mut caret),
                );
            }
            PageKind::Bool => {
                stack = stack.child(
                    Constraint::Length(1),
                    bool_page(panel, width, theme, hover, &surface, &mut flow),
                );
            }
        }
    }
    let body = BlockNode::new()
        .style(Style::new().bg(theme.tool_background))
        .padding(Padding::new(0, inset(rect.width), 0, inset(rect.width)))
        .child(Node::Stack(stack));
    let spec = Shell::new(theme.overlay_border())
        .title(title(panel, now_ms))
        .footer(footer(panel, theme))
        .hover(hover);
    (decor(&spec, theme, Node::Block(body)), caret)
}

/// 一行可拖选文本；同一面板共用一块 surface，按绘制顺序编号
fn selectable(node: TextNode, surface: &str, flow: &mut u32) -> Node<'static> {
    let order = *flow;
    *flow += 1;
    Node::Text(node.selectable_in(surface, format!("{surface}:{order}"), order))
}

/// 右缩进的空格串；编号列与符号列都以它对齐
fn indent(columns: u16) -> String {
    " ".repeat(usize::from(columns))
}

/// 编号列的宽度：按选项数量的位数，两位数右对齐
fn number_column(len: usize) -> u16 {
    u16::try_from(len.to_string().len()).unwrap_or(1).max(1)
}

fn title(panel: &RequestPanel, now_ms: u64) -> Title {
    let page = (panel.active + 1).to_string();
    let total = panel.pages.len().to_string();
    let mut meta = tf("request.progress", &[("page", &page), ("total", &total)]);
    let answered = panel
        .pages
        .iter()
        .enumerate()
        .filter(|(index, _)| panel.answered(*index))
        .count();
    if answered > 0 {
        meta.push_str(" · ");
        meta.push_str(&tf("request.answered", &[("count", &answered.to_string())]));
    }
    let remaining = answer::remaining(panel, now_ms);
    if !remaining.is_empty() {
        meta.push_str(" · ");
        meta.push_str(&remaining);
    }
    Title::new(t("request.label")).meta(meta)
}

/// 标签页：当前页用信息蓝下划线，已答页在末尾补 `✓`，其余退到暗色
fn tabs(panel: &RequestPanel, theme: &Theme, surface: &str, flow: &mut u32) -> Node<'static> {
    let mut spans = Vec::with_capacity(panel.pages.len() * 4);
    for (index, page) in panel.pages.iter().enumerate() {
        if index > 0 {
            spans.push(TextSpan::new("   ", theme.faint()));
        }
        let active = index == panel.active;
        let answered = panel.answered(index);
        let number = if active {
            theme.info().bold()
        } else if answered {
            theme.success()
        } else {
            theme.dim()
        };
        let label = if active {
            theme.info().bold().underline()
        } else if answered {
            theme.body()
        } else {
            theme.dim()
        };
        let hit = panel.hit(&format!("tab:{index}"));
        spans.push(TextSpan::new(format!("{} ", index + 1), number).hit(hit.clone()));
        spans.push(TextSpan::new(page.tab.clone(), label).hit(hit.clone()));
        if answered && !active {
            spans.push(TextSpan::new(" ✓", theme.success()).hit(hit));
        }
    }
    selectable(
        TextNode::from_spans(spans).wrap(WrapMode::NoWrap),
        surface,
        flow,
    )
}

fn prompt(
    panel: &RequestPanel,
    width: u16,
    theme: &Theme,
    cache: &mut TextCache,
    surface: &str,
    flow: &mut u32,
) -> Node<'static> {
    let page = panel.active_page();
    let marker = prompt_marker(page, width);
    let wrap_width = prompt_width(width, marker);
    let wrapped = cache.wrap(&page.prompt, wrap_width, WrapMode::Wrap);
    let mut stack = StackNode::new(Direction::Vertical);
    for row in 0..usize::from(panel.frame.prompt_rows) {
        let line = wrapped.line(row).unwrap_or_default();
        stack = stack.child(
            Constraint::Length(1),
            selectable(
                TextNode::styled(line, theme.body().bold()).wrap(WrapMode::NoWrap),
                surface,
                flow,
            ),
        );
    }
    let body = Node::Stack(stack);
    match marker {
        Some(marker) => node::layers(vec![
            body,
            Node::Text(
                TextNode::styled(marker, theme.faint())
                    .wrap(WrapMode::NoWrap)
                    .align(Align::Right),
            ),
        ]),
        None => body,
    }
}

/// 选项的标签列宽：有描述时把标签排成同宽的列，描述从同一列起
fn label_column(page: &Page, width: u16, lead: u16, tick: Tick) -> u16 {
    if !page
        .options
        .iter()
        .any(|option| option.description.is_some())
    {
        return 0;
    }
    let longest = page
        .options
        .iter()
        .map(|option| text::width(&option.label))
        .max()
        .unwrap_or(0);
    // 编号、行首勾选符号与标签后的勾位之外，再给描述留够字数
    let room = width
        .saturating_sub(
            lead.saturating_add(tick.lead_width())
                .saturating_add(tick.tail_width()),
        )
        .saturating_sub(2 + DESCRIPTION_MIN);
    longest.min(room)
}

fn options(
    panel: &mut RequestPanel,
    width: u16,
    theme: &Theme,
    surface: &str,
    flow: &mut u32,
    caret: &mut Option<TextPoint>,
) -> Node<'static> {
    let active = panel.active;
    let len = panel.pages[active].options.len();
    let rows = panel.row_count(active);
    let visible = usize::from(panel.frame.option_rows);
    let digits = number_column(rows);
    let lead_width = digits.saturating_add(2);
    // 多选保留行首方框；单选无方框，选中项在标签后打勾
    let tick = match panel.pages[active].kind {
        PageKind::Choice { multiple: true } => Tick::Check,
        _ => Tick::Mark,
    };
    let label_col = label_column(&panel.pages[active], width, lead_width, tick);
    let description_column = Choice::description_start(lead_width, tick, label_col);
    let cursor = panel.cursors[active];
    let start = cursor.start(rows);
    let mut stack = StackNode::new(Direction::Vertical);
    let mut drawn = 0;
    if panel.frame.more_above {
        let line = tf("request.more_above", &[("count", &start.to_string())]);
        stack = stack.child(
            Constraint::Length(1),
            Node::Text(
                TextNode::styled(format!("{}{line}", indent(digits + 2)), theme.faint())
                    .wrap(WrapMode::NoWrap),
            ),
        );
        drawn += 1;
    }
    for index in start..rows.min(start.saturating_add(visible)) {
        let row = if index < len {
            let option = &panel.pages[active].options[index];
            let checked = panel.option_selected(active, &option.id);
            let cursor_row = index == cursor.selected();
            let hovered = cursor.hover() == Some(index);
            let hit = panel.hit(&format!("option:{index}"));
            let lead = format!("{:>width$}. ", index + 1, width = usize::from(digits));
            let fill = if cursor_row {
                Some(theme.accent_soft())
            } else if hovered {
                Some(theme.hover())
            } else {
                None
            };
            let row = Choice {
                hit: &hit,
                lead: &lead,
                label: &option.label,
                checked,
                tick,
                description: option.description.as_deref().unwrap_or(""),
                description_column,
                trailing: "",
                mark: "",
                fill,
                lead_style: theme.faint(),
                label_style: if cursor_row {
                    theme.body().bold()
                } else {
                    theme.body()
                },
                tick_style: tick_color(tick, checked, theme),
                description_style: theme.dim(),
                trailing_style: theme.dim(),
                mark_style: theme.dim(),
                select: Some((surface, *flow)),
            };
            *flow += 1;
            row.node(Rect::new(0, 0, width, 1))
        } else {
            custom_item(
                panel, index, width, digits, tick, theme, surface, flow, caret,
            )
        };
        stack = stack.child(Constraint::Length(1), row);
        drawn += 1;
    }
    if panel.frame.more_below {
        let below = rows.saturating_sub(start.saturating_add(visible));
        let line = tf("request.more_below", &[("count", &below.to_string())]);
        stack = stack.child(
            Constraint::Length(1),
            Node::Text(
                TextNode::styled(format!("{}{line}", indent(digits + 2)), theme.faint())
                    .wrap(WrapMode::NoWrap),
            ),
        );
        drawn += 1;
    }
    while drawn < usize::from(panel.frame.body_rows) {
        stack = stack.child(Constraint::Length(1), Node::Empty);
        drawn += 1;
    }
    Node::Stack(stack)
}

fn text_page(
    panel: &mut RequestPanel,
    page: &Page,
    width: u16,
    multiline: bool,
    theme: &Theme,
    cache: &mut TextCache,
    caret: &mut Option<TextPoint>,
) -> Node<'static> {
    let active = panel.active;
    let region = panel.region(active);
    let spec = FieldSpec {
        region: &region,
        // 空字段也要有落笔的地方：提示符与答案同色，占位文案跟在后面
        prefix: "❯ ",
        tag: None,
        placeholder: page.placeholder.as_deref().unwrap_or(""),
        lines: if multiline {
            LineMode::Multi
        } else {
            LineMode::Single
        },
        frame: FieldFrame::Bare,
        tone: FieldTone::Accent,
        mask: false,
        icon: None,
    };
    let size = Size::new(width, panel.frame.body_rows.max(1));
    let editor = &panel.editors[active];
    let (node, point) = if multiline {
        let view = spec.view_scrolled(editor, size, &mut panel.scrolls[active], theme, cache);
        panel.windows[active] = view.window();
        (view.node, Some(view.caret))
    } else {
        let view = spec.view(editor, size, theme);
        panel.windows[active] = view.window();
        (view.node, Some(view.caret))
    };
    *caret = point;
    node
}

fn bool_page(
    panel: &RequestPanel,
    width: u16,
    theme: &Theme,
    hover: Option<&str>,
    surface: &str,
    flow: &mut u32,
) -> Node<'static> {
    let page = panel.active_page();
    let on = matches!(panel.answers[panel.active], Answer::Bool(true));
    let hit = panel.hit("option:0");
    let hovered = hover == Some(hit.as_str());
    let row = Choice {
        hit: &hit,
        lead: "",
        label: &page.tab,
        checked: on,
        tick: Tick::Check,
        description: "",
        description_column: 0,
        trailing: "",
        mark: "",
        fill: hovered.then(|| theme.hover()),
        lead_style: theme.faint(),
        label_style: theme.body(),
        tick_style: if on { theme.accent() } else { theme.dim() },
        description_style: theme.dim(),
        trailing_style: theme.dim(),
        mark_style: theme.dim(),
        select: Some((surface, *flow)),
    };
    *flow += 1;
    row.node(Rect::new(0, 0, width, 1))
}

/// 勾选符号的颜色：单选选中的 `✓` 取轨迹屏同款成功绿，方框沿用选中强调色
fn tick_color(tick: Tick, checked: bool, theme: &Theme) -> Style {
    match (tick, checked) {
        (Tick::Mark, true) => theme.success(),
        (_, true) => theme.accent(),
        (_, false) => theme.dim(),
    }
}

/// 行首的编号与勾选符号：只读行挂命中，编辑态压在输入位前缀的空白上
fn custom_mark(
    lead: &str,
    checked: bool,
    tick: Tick,
    theme: &Theme,
    hit: Option<&str>,
) -> Vec<TextSpan> {
    let mut spans = vec![TextSpan::new(lead.to_owned(), theme.faint())];
    if let Some(glyph) = tick.lead_glyph(checked) {
        spans.push(TextSpan::new(glyph, tick_color(tick, checked, theme)));
    }
    if let Some(hit) = hit {
        spans = spans.into_iter().map(|span| span.hit(hit)).collect();
    }
    spans
}

/// 有序列表的最后一项：自定义回答带方框，有答案即勾上；未选中时标签带下划线
#[allow(clippy::too_many_arguments)]
fn custom_item(
    panel: &mut RequestPanel,
    index: usize,
    width: u16,
    digits: u16,
    tick: Tick,
    theme: &Theme,
    surface: &str,
    flow: &mut u32,
    caret: &mut Option<TextPoint>,
) -> Node<'static> {
    let active = panel.active;
    let lead = format!("{:>width$}. ", index + 1, width = usize::from(digits));
    let selected = panel.cursors[active].selected() == index;
    let checked = panel.custom_checked(active);
    if panel.custom_open[active] {
        // 编辑态：编号叠在输入位空白前缀上，正文从标签列起笔；输入中不画勾
        let prefix = indent(text::width(&lead).saturating_add(tick.lead_width()));
        let region = panel.region(active);
        let spec = FieldSpec {
            region: &region,
            prefix: &prefix,
            tag: None,
            placeholder: t("request.custom"),
            lines: LineMode::Single,
            frame: FieldFrame::Bare,
            tone: FieldTone::Quiet,
            mask: false,
            icon: None,
        };
        let view = spec.view(&panel.editors[active], Size::new(width, 1), theme);
        panel.windows[active] = view.window();
        *caret = Some(view.caret);
        let mut layers = Vec::with_capacity(3);
        if selected {
            layers.push(node::fill(Rect::new(0, 0, width, 1), theme.accent_soft()));
        }
        layers.push(view.node);
        layers.push(node::text(
            Rect::new(0, 0, width, 1),
            TextNode::from_spans(custom_mark(&lead, checked, tick, theme, None))
                .wrap(WrapMode::NoWrap),
        ));
        return node::layers(layers);
    }
    let hit = panel.hit(&format!("option:{index}"));
    let hovered = panel.cursors[active].hover() == Some(index);
    let label_style = if selected {
        theme.body().bold()
    } else {
        theme.dim().underline()
    };
    let room = width
        .saturating_sub(text::width(&lead))
        .saturating_sub(tick.lead_width())
        .saturating_sub(tick.tail_width());
    let label = text::truncate(t("request.custom"), room);
    let mut spans = custom_mark(&lead, checked, tick, theme, Some(&hit));
    spans.push(TextSpan::new(label.clone(), label_style).hit(hit.clone()));
    let tail = tick.tail_glyph(checked);
    let tail_used = tail.map_or(0, |glyph| text::width(glyph));
    if let Some(glyph) = tail {
        spans.push(TextSpan::new(glyph, tick_color(tick, checked, theme)).hit(hit.clone()));
    }
    if checked {
        let used = text::width(&label)
            .saturating_add(tail_used)
            .saturating_add(2);
        if room > used {
            let answer = text::truncate(panel.editors[active].text(), room - used);
            spans.push(TextSpan::new(format!("  {answer}"), theme.body()).hit(hit.clone()));
        }
    }
    let text = selectable(
        TextNode::from_spans(spans).wrap(WrapMode::NoWrap),
        surface,
        flow,
    );
    let mut layers = Vec::with_capacity(3);
    if selected {
        layers.push(node::fill(Rect::new(0, 0, width, 1), theme.accent_soft()));
    } else if hovered {
        layers.push(node::fill(Rect::new(0, 0, width, 1), theme.hover()));
    }
    layers.push(node::hit(Rect::new(0, 0, width, 1), hit));
    layers.push(text);
    node::layers(layers)
}

fn footer(panel: &RequestPanel, theme: &Theme) -> Footer {
    let page = panel.active_page();
    let pages = panel.pages.len() > 1;
    let mut items = Vec::new();
    match page.kind {
        PageKind::Choice { multiple } => {
            items.push(Item::label(t("overlay.options_select")));
            if multiple {
                items.push(Item::label(t("request.toggle")));
            }
            if pages {
                items.push(Item::label(t("request.pages")));
            }
        }
        PageKind::Text { .. } => {
            if pages {
                items.push(Item::label(t("overlay.form_tab")));
            }
        }
        PageKind::Bool => {
            items.push(Item::label(t("request.change_value")));
            if pages {
                items.push(Item::label(t("request.pages")));
            }
        }
    }
    let cancel = match panel.kind {
        RequestKind::Approval | RequestKind::PlanReview => t("overlay.options_reject"),
        _ => t("overlay.form_cancel"),
    };
    items.push(Item::button(Button::new(
        panel.hit("cancel"),
        cancel,
        theme.dim(),
    )));
    let submit = match panel.kind {
        RequestKind::Approval | RequestKind::PlanReview => t("overlay.options_confirm"),
        _ => t("overlay.form_submit"),
    };
    Footer::hints(items).primary(Primary::solid(panel.hit("submit"), submit, theme))
}
