//! 主列表：列宽求解、表头与逐行拼装
//!
//! 只拼装，不自绘：表头与行共享同一份列宽，行命中覆盖整行

use tui_render::{Align, Node, Rect, Style, TextNode, WrapMode};

use super::{
    COLUMN_GAP, COLUMN_PREFIX, DATE_WIDTH, Entry, EntryKind, MAIN_PAD, NAME_MIN, SIZE_WIDTH,
    SortColumn, SortState,
};
use rikka_tui::node;
use rikka_tui::surface::fit;
use rikka_tui::text;
use rikka_tui::theme::Theme;

#[derive(Debug, Clone, Copy)]
pub(super) struct Columns {
    name: u16,
    date: u16,
    size: u16,
    date_x: u16,
    size_x: u16,
}

impl Columns {
    pub(super) fn solve(width: u16, show_size: bool) -> Self {
        let show_date = width >= NAME_MIN + COLUMN_GAP + DATE_WIDTH;
        let show_size = show_size
            && show_date
            && width >= NAME_MIN + COLUMN_GAP + DATE_WIDTH + COLUMN_GAP + SIZE_WIDTH;
        let size_x = width.saturating_sub(SIZE_WIDTH);
        let date_x = if show_size {
            size_x.saturating_sub(COLUMN_GAP + DATE_WIDTH)
        } else {
            width.saturating_sub(DATE_WIDTH)
        };
        Self {
            name: if show_date {
                date_x.saturating_sub(COLUMN_GAP)
            } else {
                width
            },
            date: if show_date { DATE_WIDTH } else { 0 },
            size: if show_size { SIZE_WIDTH } else { 0 },
            date_x,
            size_x,
        }
    }
}

pub(super) struct RowView {
    pub(super) name: String,
    pub(super) date: Option<String>,
    pub(super) size: Option<String>,
    pub(super) id: String,
    pub(super) selected: bool,
    pub(super) hovered: bool,
    pub(super) style: Style,
}

/// 主列表：表头、逐行条目与过滤无匹配时的提示
pub(super) struct FileList {
    pub(super) columns: Columns,
    pub(super) sort: SortState,
    pub(super) name_label: &'static str,
    pub(super) date_label: &'static str,
    pub(super) size_label: &'static str,
    pub(super) rows: Vec<RowView>,
    pub(super) height: u16,
    /// 列表宽度：表头底色与行命中都铺满它
    pub(super) width: u16,
    /// 过滤无匹配时的提示，画在所有行之后
    pub(super) notice: Option<String>,
    pub(super) theme: Theme,
}

impl FileList {
    pub(super) fn body_node(&self) -> Node<'static> {
        let width = self.width;
        let height = self.height;
        if width == 0 || height == 0 {
            return Node::Empty;
        }
        let theme = self.theme;
        let content_x = MAIN_PAD;
        let content_w = width.saturating_sub(MAIN_PAD * 2);
        let mut layers = vec![node::fill(Rect::new(0, 0, width, 1), theme.surface_muted())];
        // 表头三段各自可点：命中区与文字同宽，排序列用强调色标出
        let style = header_style(SortColumn::Name, self.sort, theme);
        layers.push(node::text(
            Rect::new(content_x, 0, self.columns.name, 1),
            TextNode::styled(self.name_label, style).wrap(WrapMode::NoWrap),
        ));
        layers.push(node::hit(
            Rect::new(content_x, 0, self.columns.name, 1),
            format!("{COLUMN_PREFIX}name"),
        ));
        if self.columns.date > 0 {
            let style = header_style(SortColumn::Modified, self.sort, theme);
            layers.push(node::text(
                Rect::new(content_x + self.columns.date_x, 0, self.columns.date, 1),
                TextNode::styled(self.date_label, style).wrap(WrapMode::NoWrap),
            ));
            layers.push(node::hit(
                Rect::new(content_x + self.columns.date_x, 0, self.columns.date, 1),
                format!("{COLUMN_PREFIX}modified"),
            ));
        }
        if self.columns.size > 0 {
            let style = header_style(SortColumn::Size, self.sort, theme);
            layers.push(node::text(
                Rect::new(content_x + self.columns.size_x, 0, self.columns.size, 1),
                TextNode::styled(self.size_label, style)
                    .wrap(WrapMode::NoWrap)
                    .align(Align::Right),
            ));
            layers.push(node::hit(
                Rect::new(content_x + self.columns.size_x, 0, self.columns.size, 1),
                format!("{COLUMN_PREFIX}size"),
            ));
        }
        for (offset, row) in self.rows.iter().enumerate() {
            let y = 1 + u16::try_from(offset).unwrap_or(u16::MAX);
            if y >= height {
                break;
            }
            self.row_layers(&mut layers, Rect::new(0, y, width, 1), content_x, row);
        }
        if let Some(notice) = &self.notice {
            let y = 1u16.saturating_add(u16::try_from(self.rows.len()).unwrap_or(u16::MAX));
            if y < height {
                layers.push(node::text(
                    Rect::new(content_x, y, content_w, 1),
                    TextNode::styled(fit(&format!("  {notice}"), content_w), theme.dim())
                        .wrap(WrapMode::NoWrap),
                ));
            }
        }
        node::layers(layers)
    }

    fn row_layers(
        &self,
        layers: &mut Vec<Node<'static>>,
        rect: Rect,
        content_x: u16,
        row: &RowView,
    ) {
        let theme = self.theme;
        let columns = self.columns;
        if row.selected {
            layers.push(node::fill(rect, theme.accent_soft()));
        } else if row.hovered {
            layers.push(node::fill(rect, theme.hover()));
        }
        let foreground = if row.selected {
            Style::new().fg(theme.text)
        } else {
            row.style
        };
        let secondary = if row.selected {
            foreground
        } else {
            theme.dim()
        };
        layers.push(node::text(
            Rect::new(content_x, rect.y, columns.name, 1),
            TextNode::styled(text::truncate(&row.name, columns.name), foreground)
                .wrap(WrapMode::NoWrap),
        ));
        if columns.date > 0
            && let Some(date) = &row.date
        {
            layers.push(node::text(
                Rect::new(content_x + columns.date_x, rect.y, columns.date, 1),
                TextNode::styled(date.clone(), secondary).wrap(WrapMode::NoWrap),
            ));
        }
        if columns.size > 0
            && let Some(size) = &row.size
        {
            layers.push(node::text(
                Rect::new(content_x + columns.size_x, rect.y, columns.size, 1),
                TextNode::styled(size.clone(), secondary)
                    .wrap(WrapMode::NoWrap)
                    .align(Align::Right),
            ));
        }
        layers.push(node::hit(rect, row.id.clone()));
    }
}

fn header_style(column: SortColumn, sort: SortState, theme: Theme) -> Style {
    if sort.column == column {
        theme.accent()
    } else {
        theme.dim()
    }
}

pub(super) fn entry_label(entry: &Entry) -> String {
    match entry.kind {
        EntryKind::Dir => format!("{}/", entry.name),
        _ => entry.name.clone(),
    }
}

pub(super) fn row_style(kind: EntryKind, theme: &Theme) -> Style {
    match kind {
        EntryKind::Parent => theme.dim(),
        EntryKind::Drive | EntryKind::Dir => theme.accent(),
        EntryKind::File => theme.body(),
    }
}
