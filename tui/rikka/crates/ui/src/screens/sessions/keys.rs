//! 键盘：焦点内的单键动作、Tab 轮转与列表/工作区的移动

use tui_input::{Chord, KeyCode, Modifiers};
use tui_model::caps;
use tui_shell::AppState;

use crate::input::apply_edit;
use crate::shortcuts::Entry;
use crate::{Outcome, Screen, UiAction, t};
use rikka_tui::list::{shift_hover, window_start};

use super::focus::{cycle_focus, focus_search, reset_hover_focus};
use super::items::{Listing, selected_id, selected_item};
use super::{Mode, Pane, SessionsView, TRACE_SLOT};

/// 纵向移动落到当前键盘焦点那一栏；搜索栏只收文本，不接管列表
pub(super) fn move_vertical(state: &mut SessionsView, app: &AppState, delta: i32) -> bool {
    if state.filter.is_focused() {
        return false;
    }
    match state.focus {
        Pane::Rail => move_group(state, app, delta),
        Pane::List => move_selection(state, app, delta),
    }
}

/// ←→ 先换工作区，再把键盘焦点带到工作区栏；组已到头时焦点照样过去
fn focus_rail(state: &mut SessionsView, app: &AppState, delta: i32) -> bool {
    let mut changed = move_group(state, app, delta);
    changed |= state.focus != Pane::Rail;
    state.focus = Pane::Rail;
    changed
}

/// ↑↓ 先移动会话选中项，再把键盘焦点带到列表
fn focus_list(state: &mut SessionsView, app: &AppState, delta: i32) -> bool {
    let mut changed = move_selection(state, app, delta);
    changed |= state.focus != Pane::List;
    state.focus = Pane::List;
    changed
}

/// 方向键移动工作区选中项；窗口跟着滚，指针下的悬停行随窗口平移
fn move_group(state: &mut SessionsView, app: &AppState, delta: i32) -> bool {
    let listing = Listing::new(app, state);
    let total = listing.groups.len();
    // 键盘一动窗口就贴回选中行，哪怕这次已经到边界没走成
    let changed = std::mem::take(&mut state.rail_detached);
    if total == 0 {
        return changed;
    }
    let current = listing.group;
    let next = if delta < 0 {
        current.saturating_sub(delta.unsigned_abs() as usize)
    } else {
        current.saturating_add(delta as usize).min(total - 1)
    };
    if next == current {
        return changed;
    }
    let visible = state.rail_items.max(1);
    state.group_hover = shift_hover(
        state.group_hover,
        window_start(current, visible, total),
        window_start(next, visible, total),
        total,
        visible,
    );
    state.group = listing.groups.get(next).map(|group| group.key.clone());
    state.cursor.reset();
    true
}

pub(super) fn handle_key(
    state: &mut SessionsView,
    app: &AppState,
    key: tui_input::KeyEvent,
    outcome: &mut Outcome,
) -> bool {
    if crate::global_navigation(key, outcome) {
        return false;
    }
    match state.mode {
        // 重命名的提交与取消在效果层，这里只接编辑键
        Mode::Rename => apply_edit(&crate::Effect::Key(key), &mut state.rename, None),
        // 列表页的单键动作只认裸键；带 Ctrl/Alt 的组合不落成动作
        Mode::List if key.modifiers.ctrl || key.modifiers.alt => false,
        // Tab 只换焦点，落在哪一栏都一样
        Mode::List => match key.code {
            KeyCode::Tab => cycle_focus(state, false),
            KeyCode::BackTab => cycle_focus(state, true),
            _ => handle_focus_key(state, app, key, outcome),
        },
    }
}

/// 列表态下按焦点分流：搜索栏只收过滤词，工作区栏只管工作区，
/// 单键动作（n/x/d/r）只属于会话列表
///
/// 方向键按轴归属：←→ 归工作区、↑↓ 归会话列表，做完动作把焦点带过去
fn handle_focus_key(
    state: &mut SessionsView,
    app: &AppState,
    key: tui_input::KeyEvent,
    outcome: &mut Outcome,
) -> bool {
    // 搜索栏只收过滤词：字母不再触发单键动作，纵向键也不接管列表
    if state.filter.is_focused() {
        // 上下键留给列表；其余编辑键与草稿走同一个编辑器
        if matches!(key.code, KeyCode::Up | KeyCode::Down) {
            return false;
        }
        let before = state.filter.text().len();
        if !apply_edit(&crate::Effect::Key(key), state.filter.editor_mut(), None) {
            return false;
        }
        if state.filter.text().len() != before {
            state.cursor.reset();
        }
        return true;
    }
    match state.focus {
        // 会话列表：单键动作都作用于列表选中项，只有这一栏拿着焦点才成立
        Pane::List => match key.code {
            KeyCode::Up => move_vertical(state, app, -1),
            KeyCode::Down => move_vertical(state, app, 1),
            KeyCode::Left if state.last_rail => focus_rail(state, app, -1),
            KeyCode::Right if state.last_rail => focus_rail(state, app, 1),
            KeyCode::Char('n') if app.has(caps::SESSIONS_CREATE) => {
                outcome.actions.push(UiAction::NewSession {
                    model: None,
                    agent: None,
                    effort: None,
                });
                false
            }
            KeyCode::Char('x') if app.has(caps::SESSIONS_INTERRUPT) => {
                if let Some(id) = selected_id(app, state) {
                    outcome.confirm(crate::popups::ConfirmOverlay::interrupt(id));
                    true
                } else {
                    false
                }
            }
            KeyCode::Char('d') if app.has(caps::SESSIONS_DELETE) => {
                if let Some(id) = selected_id(app, state) {
                    outcome.confirm(crate::popups::ConfirmOverlay::delete(id));
                    true
                } else {
                    false
                }
            }
            KeyCode::Char('r') if app.has(caps::SESSIONS_TITLE) => {
                if let Some(item) = selected_item(app, state) {
                    state.rename.clear();
                    state.rename.insert_text(&item.title);
                    state.mode = Mode::Rename;
                    reset_hover_focus(state);
                    true
                } else {
                    false
                }
            }
            // 搜索栏放不下时不进：看不见的过滤比搜不到更糟
            KeyCode::Char('/') if state.last_search => focus_search(state),
            // 轨迹面板挂在右侧：选中项跟着走，再按一次收起
            KeyCode::Char('t') => toggle_trace(state, app, outcome),
            KeyCode::Char('q') => {
                outcome.close_screen();
                true
            }
            _ => false,
        },
        // 工作区栏：←→ 换组；↑↓ 把焦点交给会话列表，并在那边上下走
        Pane::Rail => match key.code {
            KeyCode::Up => focus_list(state, app, -1),
            KeyCode::Down => focus_list(state, app, 1),
            KeyCode::Left => move_group(state, app, -1),
            KeyCode::Right => move_group(state, app, 1),
            KeyCode::Char('/') if state.last_search => focus_search(state),
            KeyCode::Char('q') => {
                outcome.close_screen();
                true
            }
            _ => false,
        },
    }
}

/// 键盘移动选中项；窗口重新跟上，悬停不参与
fn move_selection(state: &mut SessionsView, app: &AppState, delta: i32) -> bool {
    let len = Listing::new(app, state).visible.len();
    state.cursor.move_selection(delta, len)
}

/// `t` 开合选中会话的轨迹：已经在面板里就收起，列放不下就说一句
pub(super) fn toggle_trace(
    state: &mut SessionsView,
    app: &AppState,
    outcome: &mut Outcome,
) -> bool {
    let Some(id) = selected_id(app, state) else {
        return false;
    };
    let screen = Screen::Trajectory(id);
    if state.insets.iter().any(|plan| plan.screen == screen) {
        outcome.close_inset(screen);
        return true;
    }
    if state.inset_room.is_none() {
        outcome.info(t("inset.narrow"));
        return true;
    }
    outcome.open_inset(screen, TRACE_SLOT);
    true
}

/// 这个键是不是本屏的语义动作键：速查面板与同源断言问它，分派仍走 `handle_key`
///
/// 普通字符在搜索栏与重命名里是文本，不算动作键
pub(super) fn claims(state: &SessionsView, app: &AppState, key: tui_input::KeyEvent) -> bool {
    match state.mode {
        Mode::Rename => false,
        Mode::List if key.modifiers.ctrl || key.modifiers.alt => false,
        Mode::List if state.filter.is_focused() => matches!(
            key.code,
            KeyCode::Esc | KeyCode::Enter | KeyCode::Tab | KeyCode::BackTab
        ),
        Mode::List => match state.focus {
            Pane::List => match key.code {
                KeyCode::Up | KeyCode::Down => true,
                KeyCode::Left | KeyCode::Right => state.last_rail,
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Enter | KeyCode::Esc => true,
                KeyCode::Char('n') => app.has(caps::SESSIONS_CREATE),
                KeyCode::Char('x') => app.has(caps::SESSIONS_INTERRUPT),
                KeyCode::Char('d') => app.has(caps::SESSIONS_DELETE),
                KeyCode::Char('r') => app.has(caps::SESSIONS_TITLE),
                KeyCode::Char('/') => state.last_search,
                KeyCode::Char('t') => true,
                KeyCode::Char('q') => true,
                _ => false,
            },
            Pane::Rail => match key.code {
                KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right => true,
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Esc => true,
                KeyCode::Char('/') => state.last_search,
                KeyCode::Char('q') => true,
                _ => false,
            },
        },
    }
}

/// 面板里的条目：条件与 `claims` 一一对应
pub(super) fn sheet_entries(state: &SessionsView, app: &AppState) -> Vec<Entry> {
    if state.mode == Mode::Rename {
        return Vec::new();
    }
    let search = state.filter.is_focused();
    let list = !search && state.focus == Pane::List;
    let rail = !search && state.focus == Pane::Rail;
    let mut entries = Vec::new();
    // 工作区栏的 Enter 是空操作，只给别的焦点
    if !rail {
        entries.push(Entry::key(KeyCode::Enter, t("shortcut.open").to_owned()));
    }
    entries.push(Entry::new(
        vec![
            Chord::new(KeyCode::Tab, Modifiers::NONE),
            Chord::new(KeyCode::BackTab, Modifiers::NONE),
        ],
        t("shortcut.focus").to_owned(),
    ));
    if !search {
        entries.push(Entry::new(
            vec![
                Chord::new(KeyCode::Up, Modifiers::NONE),
                Chord::new(KeyCode::Down, Modifiers::NONE),
            ],
            t("shortcut.move").to_owned(),
        ));
    }
    if rail || state.last_rail {
        entries.push(Entry::new(
            vec![
                Chord::new(KeyCode::Left, Modifiers::NONE),
                Chord::new(KeyCode::Right, Modifiers::NONE),
            ],
            t("shortcut.workspace").to_owned(),
        ));
    }
    if !search && state.last_search {
        entries.push(Entry::key(
            KeyCode::Char('/'),
            t("shortcut.search").to_owned(),
        ));
    }
    if list {
        if app.has(caps::SESSIONS_CREATE) {
            entries.push(Entry::key(
                KeyCode::Char('n'),
                t("action.new_session").to_owned(),
            ));
        }
        if app.has(caps::SESSIONS_INTERRUPT) {
            entries.push(Entry::key(
                KeyCode::Char('x'),
                t("shortcut.interrupt").to_owned(),
            ));
        }
        if app.has(caps::SESSIONS_DELETE) {
            entries.push(Entry::key(
                KeyCode::Char('d'),
                t("shortcut.delete").to_owned(),
            ));
        }
        if app.has(caps::SESSIONS_TITLE) {
            entries.push(Entry::key(
                KeyCode::Char('r'),
                t("shortcut.rename").to_owned(),
            ));
        }
        entries.push(Entry::key(
            KeyCode::Char('t'),
            t("action.open_trajectory").to_owned(),
        ));
    }
    if !search {
        entries.push(Entry::key(
            KeyCode::Char('q'),
            t("shortcut.quit_screen").to_owned(),
        ));
    }
    entries.push(Entry::key(KeyCode::Esc, t("shortcut.back").to_owned()));
    entries
}

/// 滚轮只滚可见窗口，选中项留在原处
pub(super) fn scroll_list(state: &mut SessionsView, app: &AppState, delta: i32) -> bool {
    let len = Listing::new(app, state).visible.len();
    state.cursor.scroll(delta, len)
}

/// 滚轮滚工作区窗口：选中项不动，窗口脱钩；指针没动，悬停行随窗口平移
pub(super) fn scroll_rail(state: &mut SessionsView, app: &AppState, delta: i32) -> bool {
    let listing = Listing::new(app, state);
    let total = listing.groups.len();
    let visible = state.rail_items.max(1);
    if total == 0 || delta == 0 {
        return false;
    }
    let from = state.rail_start(listing.group, visible, total);
    let max = total.saturating_sub(visible);
    let next = i32::try_from(from)
        .unwrap_or(i32::MAX)
        .saturating_add(delta)
        .clamp(0, i32::try_from(max).unwrap_or(i32::MAX)) as usize;
    if next == from && !state.rail_detached {
        return false;
    }
    let hover = shift_hover(state.group_hover, from, next, total, visible);
    let changed = next != from || hover != state.group_hover;
    state.group_hover = hover;
    state.rail_offset = next;
    state.rail_detached = true;
    changed
}
