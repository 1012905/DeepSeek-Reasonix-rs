//! 焦点：谁拿键盘、进出搜索栏与重命名时的复位、Tab 在栏间轮转

use super::{Pane, SessionsView};

/// 把键盘交给搜索栏：不动过滤词，也不动选中项——只有词变了才回第一条
pub(super) fn focus_search(state: &mut SessionsView) -> bool {
    let mut changed = state.filter.focus();
    changed |= state.cursor.clear_hover();
    changed |= state.group_hover.take().is_some();
    changed
}

/// 离开搜索栏：先清词，再回列表。Esc 与底栏返回按钮共用这条出口
pub(super) fn leave_search(state: &mut SessionsView) {
    if state.filter.leave() {
        state.cursor.reset();
    }
    state.focus = Pane::List;
}

/// 编辑期不收悬停；进出编辑态都复位悬停，让焦点回到列表
pub(super) fn reset_hover_focus(state: &mut SessionsView) {
    state.filter.unfocus();
    state.group_hover = None;
    state.cursor.clear_hover();
    state.focus = Pane::List;
}

/// Tab 在放得下的栏之间轮转：工作区 → 列表 → 搜索 → 工作区
pub(super) fn cycle_focus(state: &mut SessionsView, reverse: bool) -> bool {
    let mut panes = Vec::with_capacity(2);
    if state.last_rail {
        panes.push(Pane::Rail);
    }
    panes.push(Pane::List);
    // 搜索栏排在最后一位；它由 `SearchField` 自己记聚焦态
    let searches = state.last_search;
    let mut changed = !searches && state.filter.unfocus();
    let total = panes.len() + usize::from(searches);
    let searching = state.filter.is_focused();
    let index = if searching {
        panes.len()
    } else {
        panes
            .iter()
            .position(|pane| *pane == state.focus)
            .unwrap_or(0)
    };
    let next = if reverse {
        (index + total - 1) % total
    } else {
        (index + 1) % total
    };
    if next == panes.len() {
        return state.filter.focus() || changed;
    }
    changed |= state.filter.unfocus();
    changed |= state.focus != panes[next];
    state.focus = panes[next];
    changed
}
