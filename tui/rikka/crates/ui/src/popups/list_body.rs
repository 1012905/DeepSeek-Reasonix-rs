//! 历史浮层的列表行和导航
//!
//! 只收两件事：一行只读列表长什么样、点击/滚轮/悬停/上下键怎么动游标。
//! 标题、空态、几何、Enter/Esc 与回填仍留窗口自己，这些本来就不同

use tui_input::KeyCode;
use tui_render::{Style, TextSpan};

use rikka_tui::list::{ClickEntry, ListCursor, click_row, hover_row};
use rikka_tui::select::SelectRow;
use rikka_tui::theme::Theme;

/// 一行只读列表：两格缩进、选中整行底色、悬停弱底
///
/// 返回这一行的整行底色；文字段不补空格，底色与 `{prefix}{index}` 命中
/// 都由调用方用 `surface::list_row` 另铺一层
pub(super) fn push_row(
    spans: &mut Vec<TextSpan>,
    text: &str,
    index: usize,
    cursor: &ListCursor,
    inner: u16,
    theme: &Theme,
) -> Option<Style> {
    let selected = index == cursor.selected();
    let hovered = !selected && cursor.hover() == Some(index);
    let style = if selected {
        Style::new().fg(theme.text)
    } else {
        theme.body()
    };
    let mut row = SelectRow::new(text, style).prefix("  ");
    if selected {
        row = row.fill(theme.accent_soft());
    } else if hovered {
        row = row.fill(theme.hover());
    }
    spans.push(row.text_span(inner));
    row.fill_style()
}

/// 列表自己处理了这条 effect；`Entered` 表示点击已经够到进入
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Nav {
    Changed,
    Entered(usize),
}

/// 点击、滚轮、悬停与上下键的唯一交互路径；`entry` 决定点击几下才进入
pub(super) fn navigate(
    cursor: &mut ListCursor,
    len: usize,
    effect: &crate::Effect,
    prefix: &str,
    entry: ClickEntry,
) -> Option<Nav> {
    match effect {
        crate::Effect::Hit { id, count, .. } => click_row(cursor, id, prefix, len, *count, entry)
            .map(|(index, entered)| {
                if entered {
                    Nav::Entered(index)
                } else {
                    Nav::Changed
                }
            }),
        crate::Effect::Scroll { lines, .. } => {
            cursor.scroll(lines.signum(), len).then_some(Nav::Changed)
        }
        crate::Effect::Hover(target) => {
            let hover = hover_row(target.as_deref(), prefix, len);
            cursor.set_hover(hover, len).then_some(Nav::Changed)
        }
        crate::Effect::Key(key) => {
            let delta = match key.code {
                KeyCode::Up => -1,
                KeyCode::Down => 1,
                _ => return None,
            };
            cursor.move_selection(delta, len).then_some(Nav::Changed)
        }
        _ => None,
    }
}
