//! 面板排版：导航栏宽度让位、行视图装配、侧栏与底栏，最后套上面板

use tui_render::{Constraint, Direction, Node, Rect, Size, StackNode, TextPoint};

use super::chrome::{Breadcrumb, Sidebar, SidebarFooter, SidebarLine};
use super::format::{format_size, format_time};
use super::list::{Columns, FileList, RowView, entry_label, row_style};
use super::nav::crumbs;
use super::{
    CLOSE, FilePickMode, FilePickerOverlay, HIDDEN, ITEM_PREFIX, MAIN_PAD, MAX_HEIGHT, MAX_WIDTH,
    NAV_PREFIX, PANEL, PARENT, PATH_BUTTON, PATH_REGION, SEARCH_REGION, SELECT, SIDEBAR_MIN_INNER,
    SIDEBAR_WIDTH, SYSTEM_PICKER,
};
use crate::i18n::t;
use rikka_tui::button::{Button, Item, Primary};
use rikka_tui::editor::LineMode;
use rikka_tui::field::{FieldFrame, FieldSpec, FieldTone};
use rikka_tui::surface::{Anchor, Extent, Footer, Shell, Title, inner_width, place, shell};
use rikka_tui::theme::Theme;

pub(super) fn compose(
    picker: &mut FilePickerOverlay,
    content: Rect,
    theme: &Theme,
    hover: Option<&str>,
) -> (Node<'static>, Option<TextPoint>) {
    let width = content.width.saturating_sub(2).clamp(1, MAX_WIDTH);
    let height = content.height.saturating_sub(2).clamp(1, MAX_HEIGHT);
    let rect = place(Extent { width, height }, Anchor::Center, content, content);
    let inner_w = inner_width(rect.width);
    let inner_h = rect.height.saturating_sub(2);
    // 导航栏 1 + 底栏 2
    let body_h = inner_h.saturating_sub(3);
    let rows_room = usize::from(body_h.saturating_sub(1)).max(1);

    // 导航栏只有路径与搜索：窗口名与所在目录进了上边框
    let mut search_w = if inner_w >= 52 {
        (inner_w / 4).clamp(18, 28)
    } else {
        0
    };
    let mut path_w = inner_w.saturating_sub(search_w);
    if path_w < 10 && search_w > 0 {
        search_w = 0;
        path_w = inner_w;
    }
    // 搜索行画不下就不留过滤态：看不见的聚焦比搜不到更糟，与会话屏同一条规则。
    // 计数放在它后面：词这一帧刚被清掉时列表也要当帧恢复
    picker.search_drawn = search_w > 0;
    if search_w == 0 && picker.filter.leave() {
        picker.cursor.reset();
    }

    let count = picker.visible_count();
    picker.cursor.set_visible(rows_room);
    picker.cursor.clamp(count);
    let start = picker.cursor.start(count);
    let shown = count.min(rows_room);

    let mut caret = None;
    let mut nav_stack = StackNode::new(Direction::Horizontal);
    let path_node = if picker.editing {
        let spec = FieldSpec {
            region: PATH_REGION,
            prefix: "",
            tag: None,
            placeholder: t("file_picker.placeholder"),
            lines: LineMode::Single,
            frame: FieldFrame::Bare,
            tone: FieldTone::Quiet,
            mask: false,
            icon: None,
        };
        let view = spec.view(&picker.path, Size::new(path_w.max(1), 1), theme);
        picker.path_window = view.window();
        caret = Some(view.caret);
        view.node
    } else {
        Breadcrumb {
            crumbs: crumbs(picker.current.as_deref()),
            hover: hover.map(str::to_owned),
            theme: *theme,
            width: path_w,
        }
        .body_node()
    };
    nav_stack = nav_stack.child(Constraint::Fill(1), path_node);
    if search_w > 0 {
        let view = picker.filter.view(SEARCH_REGION, search_w, theme);
        if picker.filter.is_focused() {
            caret = Some(view.caret.clone());
        }
        nav_stack = nav_stack.child(Constraint::Length(search_w), view.node);
    }
    let nav = Node::Stack(nav_stack);

    let rows: Vec<RowView> = picker
        .visible()
        .skip(start)
        .take(shown)
        .enumerate()
        .map(|(offset, entry)| {
            let index = start + offset;
            let selected = index == picker.cursor.selected();
            RowView {
                name: entry_label(entry),
                date: entry
                    .modified_ms
                    .map(|ms| format_time(ms, picker.utc_offset)),
                size: entry.size.map(format_size),
                id: format!("{ITEM_PREFIX}{index}"),
                selected,
                hovered: !selected && picker.cursor.hover() == Some(index),
                style: row_style(entry.kind, theme),
            }
        })
        .collect();
    let no_match = !picker.read_failed
        && !picker.filter.is_empty()
        && picker.entries.iter().all(|entry| !picker.matches(entry));

    let sidebar_w = if inner_w >= SIDEBAR_MIN_INNER {
        SIDEBAR_WIDTH.min(inner_w / 3).max(16)
    } else {
        0
    };
    let main_w = inner_w.saturating_sub(sidebar_w);
    let columns = Columns::solve(main_w.saturating_sub(MAIN_PAD * 2), picker.show_size);
    let list = FileList {
        columns,
        sort: picker.sort,
        name_label: t("file_picker.column_name"),
        date_label: t("file_picker.column_modified"),
        size_label: t("file_picker.column_size"),
        rows,
        height: body_h,
        width: main_w,
        notice: no_match.then(|| t("file_picker.no_match").to_owned()),
        theme: *theme,
    }
    .body_node();

    let body = if sidebar_w > 0 {
        let active = picker.active_nav();
        let mut lines = Vec::new();
        let mut item_index = 0usize;
        for (section_index, section) in picker.nav.iter().enumerate() {
            if section_index > 0 {
                lines.push(SidebarLine::blank());
            }
            lines.push(SidebarLine::header(t(section.title)));
            for item in &section.items {
                let id = format!("{NAV_PREFIX}{item_index}");
                let hovered = hover == Some(id.as_str());
                lines.push(SidebarLine::item(
                    item.label.clone(),
                    id,
                    active == Some(item_index),
                    hovered,
                ));
                item_index += 1;
            }
        }
        let system_label = if picker.system_pending.is_some() {
            t("file_picker.system_picker_pending")
        } else {
            t("file_picker.system_picker")
        };
        let sidebar = Sidebar {
            lines,
            footer: Some(SidebarFooter {
                label: system_label.to_owned(),
                id: SYSTEM_PICKER.to_owned(),
                hovered: hover == Some(SYSTEM_PICKER),
            }),
            theme: *theme,
            width: sidebar_w,
            height: body_h,
        }
        .body_node();
        let mut stack = StackNode::new(Direction::Horizontal);
        stack = stack.child(Constraint::Length(sidebar_w), sidebar);
        stack = stack.child(Constraint::Fill(1), list);
        Node::Stack(stack)
    } else {
        list
    };

    let select_label = match picker.mode {
        FilePickMode::Dir => t("file_picker.select_dir"),
        FilePickMode::File => t("file_picker.select_file"),
    };
    let hints = vec![
        Item::button(Button::new(PARENT, t("file_picker.parent"), theme.dim())),
        Item::button(Button::new(PATH_BUTTON, t("file_picker.path"), theme.dim())),
        Item::button(Button::new(
            HIDDEN,
            if picker.show_hidden {
                t("file_picker.hidden_hide")
            } else {
                t("file_picker.hidden_show")
            },
            theme.dim(),
        )),
    ];
    let footer = Footer::hints(hints).primary(Primary::solid(SELECT, select_label, theme));

    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(Constraint::Length(1), nav);
    stack = stack.child(Constraint::Fill(1), body);
    // 当前位置交给面包屑，标题只留窗口名
    // 等系统选择器时窗口收不起来，右上角的 Esc 一并撤掉
    let mut title = Title::new(t(title_key(picker.mode)));
    if picker.system_pending.is_none() {
        title = title.close(CLOSE);
    }
    (
        shell(
            rect,
            Shell::new(theme.overlay_border())
                .shield(PANEL)
                .title(title)
                .footer(footer)
                .hover(hover),
            theme,
            Node::Stack(stack),
        ),
        caret,
    )
}

fn title_key(mode: FilePickMode) -> &'static str {
    match mode {
        FilePickMode::Dir => "file_picker.title_dir",
        FilePickMode::File => "file_picker.title_file",
    }
}
