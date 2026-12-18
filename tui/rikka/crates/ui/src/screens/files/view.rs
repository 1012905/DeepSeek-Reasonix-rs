//! 文件树的版面：头部、贴顶父目录、缩进行与空态
//!
//! 只拼装，不自绘：每行是「底色 + 缩进引导线 + 折叠按钮 + 图标 + 名字 + 标记」
//! 的层叠，命中区逐行登记；行不写成可选文字，双击才能拿到 `Hit { count: 2 }`。
//! 贴顶父目录是钉在正文顶部的上下文，不是真实行：不登记行命中，只有折叠箭头
//! 可点；整行用下划线标出来，表示它不在当前位置

use std::path::Path;

use tui_fs::git::Code;
use tui_render::{BlockNode, Node, Rect, Style, TextCache, TextNode, WrapMode};

use super::tree::ancestor_rows;
use crate::layout::content_rect;
use crate::screens::files::{FilesRow, FilesView, GitView, RowMark};
use crate::view::{Cx, Surface};
use crate::window::WindowId;
use crate::{Theme, t};
use rikka_tui::button::{self, Button, Item};
use rikka_tui::list::ListCursor;
use rikka_tui::node;
use rikka_tui::text;

/// 文件树：头部、缩进行与空态
pub(crate) fn render_files(
    view: &mut FilesView,
    cx: &Cx<'_>,
    area: Rect,
    cache: &mut TextCache,
) -> Surface {
    let _ = cache;
    let content = content_rect(area.width, area.height);
    let theme = cx.theme;
    let hover = cx.hover.map(str::to_owned);
    let show_header = content.height >= 2;
    let show_hint = content.height >= 4;
    let body_rows = content
        .height
        .saturating_sub(u16::from(show_header))
        .saturating_sub(u16::from(show_hint));
    let count = view.rows().len();
    let body = usize::from(body_rows);
    // 贴顶行先算：它占的是正文高度，可见行数少几行，窗口起点要跟着重算
    let sticky_indices = sticky_plan(view.rows(), view.cursor(), body);
    view.cursor_mut()
        .set_visible(body.saturating_sub(sticky_indices.len()).max(1));
    view.cursor_mut().clamp(count);
    let start = view.cursor().start(count);
    let visible = body.saturating_sub(sticky_indices.len());
    let shown = count.saturating_sub(start).min(visible);
    let row_prefix = format!("files:{}:row:", cx.column.raw());
    let toggle_prefix = format!("files:{}:toggle:", cx.column.raw());

    let changed = view.changed();
    let selected = view.cursor().selected();
    let hovered = view.cursor().hover();
    let row_view = |index: usize, row: &FilesRow, sticky: bool| {
        let (mark, mark_style) = row_mark(row.mark, theme);
        let style = row_style(row.dir, row.hidden, theme);
        FileRowView {
            id: if sticky {
                String::new()
            } else {
                format!("{row_prefix}{index}")
            },
            indent: row.depth.saturating_mul(2),
            // 目录收起 `>`、展开 `∨`；箭头是按钮，只看改动是平铺列表，不给折叠标记。
            // 文案不带尾随空格：悬停底色只盖箭头一格，第二格是布局留白
            marker: (row.dir && !changed).then(|| {
                Button::new(
                    format!("{toggle_prefix}{index}"),
                    if row.expanded { "∨" } else { ">" },
                    style,
                )
            }),
            // 展开态用打开的文件夹，收起/平铺用合上的；文件是纸页
            icon: if row.dir {
                if row.expanded && !changed {
                    "📂"
                } else {
                    "📁"
                }
            } else {
                "📄"
            },
            name: row.name.clone(),
            // 贴顶行不是光标所在行：不画选中/悬停底色，也不吃行命中
            selected: !sticky && index == selected,
            hovered: !sticky && index != selected && hovered == Some(index),
            style,
            mark,
            mark_style,
            sticky,
        }
    };
    let rows: Vec<FileRowView> = view
        .rows()
        .iter()
        .enumerate()
        .skip(start)
        .take(shown)
        .map(|(index, row)| row_view(index, row, false))
        .collect();
    let sticky: Vec<FileRowView> = sticky_indices
        .iter()
        .map(|&index| row_view(index, &view.rows()[index], true))
        .collect();

    // 占位不可选；读失败与截断已弹 toast，根读失败时也不再写「（空）」
    let placeholder = if view.changed() && count == 0 {
        Some(t("files.changed_empty").to_owned())
    } else if count == 0 && !view.root_failed() {
        Some(t("files.empty").to_owned())
    } else {
        None
    };

    let (header, count) = header_text(&view.root, view.git(), view.changed());
    let hint = hint_items(cx.column, view, theme);
    // 提示行是列底的状态行，贴到列右沿留一格：正文两边各留白，它多借一列
    // 右边距，开关文案加长后窄列里也放得下「插入」
    let hint_width = area
        .width
        .saturating_sub(content.x)
        .saturating_sub(1)
        .max(content.width);
    let node = FilesNode {
        header,
        count,
        hint,
        hover,
        sticky,
        rows,
        placeholder,
        show_header,
        show_hint,
        theme,
        faint: !cx.focused,
        width: content.width,
        hint_width,
        height: content.height,
    };
    let base = Node::Block(BlockNode::new().style(theme.surface()).child(Node::Area {
        rect: Rect::new(content.x, content.y, hint_width, content.height),
        child: Box::new(body_node(&node)),
    }));
    Surface {
        root: base,
        content: content.offset(area.x, 0),
        input: content.offset(area.x, 0),
        status: false,
        host: None,
        slots: Vec::new(),
        caret: None,
        cursor: tui_render::CursorShape::Bar,
        popup_caret: false,
        suppress_caret: false,
        notify_rows: content.height.saturating_sub(1),
    }
}

/// 根名；根本身没有名字（`/`、`C:\`）时取它的显示路径
fn root_label(root: &Path) -> String {
    root.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| tui_fs::display_slash(root))
}

/// 头部：根名；在仓库里时接 `:分支名`。改动数单独返回，贴右沿画
fn header_text(root: &Path, git: &GitView, changed: bool) -> (String, Option<String>) {
    let mut text = root_label(root);
    let mut count = None;
    match (&git.status, &git.error) {
        (Some(status), _) => {
            if let Some(branch) = &status.branch {
                text.push(':');
                text.push_str(branch);
            }
            count = Some(status.entries.len().to_string());
        }
        (None, Some(tui_fs::git::GitError::Unavailable | tui_fs::git::GitError::Timeout)) => {
            text.push_str(&format!("   {}", t("files.git_unavailable")))
        }
        (None, Some(tui_fs::git::GitError::Failed(message))) => {
            text.push_str(&format!("   {}: {message}", t("files.git_failed")));
        }
        // 不是仓库只显示根名，不伪造 git 段
        _ => {}
    }
    if changed {
        text.push_str(&format!("   {}", t("files.changed")));
    }
    (text, count)
}

fn row_mark(mark: Option<RowMark>, theme: Theme) -> (Option<&'static str>, Style) {
    match mark {
        Some(RowMark::File(code)) => {
            let (letter, style) = match code {
                Code::Modified => ("M", theme.warning()),
                Code::TypeChange => ("T", theme.warning()),
                Code::Added => ("A", theme.accent()),
                Code::Untracked => ("U", theme.accent()),
                Code::Deleted => ("D", theme.error()),
                Code::Renamed => ("R", Style::new().fg(theme.user)),
                Code::Conflict => ("C", theme.error().bold()),
            };
            (Some(letter), style)
        }
        Some(RowMark::Dir { conflict }) => (
            Some("•"),
            if conflict {
                theme.error()
            } else {
                theme.warning()
            },
        ),
        None => (None, theme.dim()),
    }
}

fn row_style(dir: bool, hidden: bool, theme: Theme) -> Style {
    if hidden {
        theme.dim()
    } else if dir {
        theme.accent()
    } else {
        theme.body()
    }
}

/// 底栏提示项：每项都是按钮，点击走与对应按键相同的落点；窄列放不下时
/// 从尾往前整项裁掉，插入这条先留下
fn hint_items(column: WindowId, state: &FilesView, theme: Theme) -> Vec<Item<'static>> {
    let mut items = vec![hint(column, "insert", t("files.key_insert"), theme)];
    // 没有 git 快照（不是仓库、git 取不到或还没回来）就没有可切的目标
    if state.git().status.is_some() {
        items.push(hint(
            column,
            "changed",
            if state.changed() {
                t("files.key_tree")
            } else {
                t("files.key_changed")
            },
            theme,
        ));
    }
    items.push(hint(
        column,
        "hidden",
        if state.show_hidden() {
            t("files.key_hide")
        } else {
            t("files.key_show")
        },
        theme,
    ));
    items
}

/// 底栏按钮带列身份：并排两棵树各有自己的底栏
fn hint(column: WindowId, name: &str, text: &'static str, theme: Theme) -> Item<'static> {
    Item::button(Button::new(
        format!("files:{}:hint:{name}", column.raw()),
        text,
        theme.dim(),
    ))
}

/// 行首占宽：折叠标记 2 列 + 图标 2 列 + 间隔 1 列
const PREFIX_WIDTH: u16 = 5;

/// 头部改动数与标题之间留的空列
const HEADER_GAP: u16 = 2;

/// 头部标题至少要有这么多列才画改动数；不够就整段让给标题
const HEADER_MIN_TITLE: u16 = 6;

/// 树整体从内容区左沿退一格：行内容与列边之间留一点空
const ROW_INSET: u16 = 1;

struct FileRowView {
    /// 行命中 id；贴顶行没有真实行号，留空
    id: String,
    indent: u16,
    /// 折叠标记按钮：目录 `>`/`∨`，文件与平铺行为空
    marker: Option<Button<'static>>,
    /// 图标列：目录 📁/📂（展开），文件 📄
    icon: &'static str,
    name: String,
    selected: bool,
    hovered: bool,
    style: Style,
    mark: Option<&'static str>,
    mark_style: Style,
    /// 贴顶父目录行：不吃选中/悬停，整行压一条下划线
    sticky: bool,
}

struct FilesNode {
    header: String,
    /// 仓库改动数：贴右沿画，不跟在标题后面
    count: Option<String>,
    /// 底栏提示：方向键只是说明，其余是按钮
    hint: Vec<Item<'static>>,
    /// 指针下的按钮 id；只用来铺悬停底色
    hover: Option<String>,
    /// 贴顶父目录：滚出视口的祖先链，由外向内
    sticky: Vec<FileRowView>,
    rows: Vec<FileRowView>,
    placeholder: Option<String>,
    show_header: bool,
    show_hint: bool,
    theme: Theme,
    faint: bool,
    /// 内容区宽度：行内各段的截断都按它算
    width: u16,
    /// 底栏提示行可用宽：比正文多借一列右边距
    hint_width: u16,
    height: u16,
}

/// 整屏的层：头部、贴顶父目录、逐行内容与底栏提示
fn body_node(node: &FilesNode) -> Node<'static> {
    let width = node.width;
    let height = node.height;
    if width == 0 || height == 0 {
        return Node::Empty;
    }
    let theme = node.theme;
    let decoration = if node.faint {
        theme.faint()
    } else {
        theme.dim()
    };
    let mut layers = Vec::new();
    let mut y = 0u16;
    if node.show_header {
        // 头部是这一列的当前位置，用正文色：不跟着正文的次要文字退档
        let header_style = if node.faint {
            theme.faint()
        } else {
            theme.body()
        };
        // 改动数贴右沿：标题与它之间留两列，别把标题挤没
        let count = node.count.as_deref().filter(|count| {
            width.saturating_sub(text::width(count).saturating_add(HEADER_GAP)) >= HEADER_MIN_TITLE
        });
        let count_w = count.map_or(0, text::width);
        let title_room = if count.is_some() {
            width.saturating_sub(count_w).saturating_sub(HEADER_GAP)
        } else {
            width
        };
        layers.push(node::text(
            Rect::new(0, y, title_room, 1),
            TextNode::styled(text::truncate(&node.header, title_room), header_style)
                .wrap(WrapMode::NoWrap),
        ));
        if let Some(count) = count {
            layers.push(node::text(
                Rect::new(width.saturating_sub(count_w), y, count_w, 1),
                TextNode::styled(count, header_style).wrap(WrapMode::NoWrap),
            ));
        }
        y = y.saturating_add(1);
    }
    for row in &node.sticky {
        if y >= height {
            break;
        }
        row_layers(&mut layers, width, y, row, node);
        y = y.saturating_add(1);
    }
    for row in &node.rows {
        if y >= height {
            break;
        }
        row_layers(&mut layers, width, y, row, node);
        y = y.saturating_add(1);
    }
    if let Some(placeholder) = &node.placeholder
        && y < height
    {
        layers.push(node::text(
            Rect::new(2, y, width.saturating_sub(2), 1),
            TextNode::styled(
                text::truncate(placeholder, width.saturating_sub(2)),
                decoration,
            )
            .wrap(WrapMode::NoWrap),
        ));
    }
    if node.show_hint {
        let hint_y = height.saturating_sub(1);
        // 窄列放不下时先丢末尾的开关提示：插入是这棵树的主操作，
        // 不能因为后面的开关文案变长就整项消失
        let mut items = node.hint.clone();
        while items.len() > 1 && button::row_width(&items) > node.hint_width {
            items.pop();
        }
        layers.push(Node::Area {
            rect: Rect::new(0, hint_y, node.hint_width, 1),
            child: Box::new(button::row_node(
                items,
                node.hover.as_deref(),
                theme,
                node.faint,
            )),
        });
    }
    node::layers(layers)
}

/// 一行：底色、引导线、折叠按钮、图标、名字与行尾标记
fn row_layers(
    layers: &mut Vec<Node<'static>>,
    width: u16,
    y: u16,
    row: &FileRowView,
    node: &FilesNode,
) {
    let theme = node.theme;
    let line = Rect::new(0, y, width, 1);
    if row.sticky {
        // 贴顶行铺自己的底色：下划线落在空白格上也要有可用的前景色
        layers.push(node::fill(line, theme.surface().fg(theme.muted)));
    } else if row.selected {
        layers.push(node::fill(line, theme.accent_soft()));
    } else if row.hovered {
        layers.push(node::fill(line, theme.hover()));
    }
    // 引导线：每层在父级的标记列画一根 `│`，缩进再深也知道自己在谁下面。
    // 用框线字符而不是 `|`：笔形上下接满整格，行与行之间才不留白
    let depth = row.indent / 2;
    let x = ROW_INSET.saturating_add(row.indent).min(width);
    for level in 0..depth {
        let guide_x = ROW_INSET.saturating_add(level.saturating_mul(2)).min(width);
        layers.push(node::text(
            Rect::new(guide_x, y, 1, 1),
            TextNode::styled("│", theme.dim()).wrap(WrapMode::NoWrap),
        ));
    }
    // 整行先登记命中；折叠按钮随后登记，同 z 时后登记的赢，箭头落在自己那块。
    // 贴顶行没有真实行号，只留折叠按钮
    if !row.sticky {
        layers.push(node::hit(line, row.id.clone()));
    }
    if let Some(marker) = &row.marker {
        let hover = if row.selected {
            None
        } else {
            node.hover.as_deref()
        };
        layers.push(Node::Area {
            rect: Rect::new(x, y, marker.width().min(width.saturating_sub(x)), 1),
            child: Box::new(button::node(
                marker.clone(),
                tui_render::Align::Left,
                hover,
                theme,
            )),
        });
    }
    layers.push(node::text(
        Rect::new(
            x.saturating_add(2),
            y,
            width.saturating_sub(x.saturating_add(2)),
            1,
        ),
        TextNode::styled(row.icon, row.style).wrap(WrapMode::NoWrap),
    ));
    let name_x = x.saturating_add(PREFIX_WIDTH);
    let mark_room = u16::from(row.mark.is_some()) * 2;
    let room = width.saturating_sub(name_x).saturating_sub(mark_room);
    let style = if row.selected {
        Style::new().fg(theme.text)
    } else {
        row.style
    };
    layers.push(node::text(
        Rect::new(name_x, y, room, 1),
        TextNode::styled(text::truncate(&row.name, room), style).wrap(WrapMode::NoWrap),
    ));
    if let Some(mark) = row.mark {
        layers.push(node::text(
            Rect::new(width.saturating_sub(1), y, 1, 1),
            TextNode::styled(mark, row.mark_style).wrap(WrapMode::NoWrap),
        ));
    }
    // 下划线最后压上去：盖住文字、引导线与悬停底色，整行一格不漏
    if row.sticky {
        layers.push(node::patch(line, Style::new().underline()));
    }
}

/// 贴顶行：顶部可见行的整条祖先链。先按整高算窗口，再扣掉祖先行重算；
/// 扣行只会把窗口往下推，但窗口跨子树边界时会撞上「贴了换成浅层子树、
/// 不贴又回到深层子树」的一对互斥状态。嗅到循环就放弃贴顶，宁可少贴也
/// 不让画面在两帧之间来回翻
pub(super) fn sticky_plan(rows: &[FilesRow], cursor: &ListCursor, body: usize) -> Vec<usize> {
    let full = probe_start(cursor, body, rows.len());
    if body < 2 || rows.is_empty() || full == 0 {
        return Vec::new();
    }
    let mut count = 0;
    let mut tried = Vec::new();
    // 每轮至少多贴一行，最多 body - 1 轮；层数深的窗口要一轮一轮爬上去
    for _ in 0..body {
        let start = probe_start(cursor, body - count, rows.len());
        let chain = ancestor_rows(rows, start);
        let next = chain.len().min(body - 1);
        if next == count {
            return chain[chain.len() - count..].to_vec();
        }
        if tried.contains(&next) {
            break;
        }
        tried.push(next);
        count = next;
    }
    Vec::new()
}

/// 不动游标，按给定可见行数试算窗口起点
fn probe_start(cursor: &ListCursor, visible: usize, len: usize) -> usize {
    let mut probe = *cursor;
    probe.set_visible(visible);
    probe.clamp(len);
    probe.start(len)
}
