//! 输入分派：效果与命中区落到本屏状态，键盘细节在 `keys`

use tui_model::caps;
use tui_shell::Action;
use tui_shell::AppState;

use crate::input::{CaretTarget, apply_edit, cut_text};
use crate::window::Op;
use crate::{Outcome, Screen, UiAction};
use rikka_tui::list::{ClickEntry, click_row, parse_row, row_index};

use super::focus::{cycle_focus, leave_search, reset_hover_focus};
use super::items::{Listing, selected_id, selected_item};
use super::keys::{handle_key, move_vertical, scroll_list, scroll_rail, toggle_trace};
use super::{Mode, Pane, RENAME_REGION, SEARCH_REGION, SessionsView};

pub(super) fn handle(
    state: &mut SessionsView,
    app: &AppState,
    effects: &[crate::Effect],
) -> Outcome {
    let mut outcome = Outcome::default();
    for effect in effects {
        match effect {
            crate::Effect::Action(Action::SendPrompt) => match state.mode {
                Mode::Rename => {
                    let title = state.rename.text().trim().to_owned();
                    // 空标题视为放弃重命名：改名不该把会话名清空
                    if !title.is_empty()
                        && app.has(caps::SESSIONS_TITLE)
                        && let Some(id) = selected_id(app, state)
                    {
                        outcome
                            .actions
                            .push(UiAction::Rename { session: id, title });
                    }
                    state.mode = Mode::List;
                    reset_hover_focus(state);
                }
                // 焦点在工作区栏时 Enter 不是进入会话：那一栏只选工作区
                Mode::List if state.focus == Pane::Rail && !state.filter.is_focused() => {}
                Mode::List => {
                    if let Some(id) = selected_id(app, state) {
                        outcome.open(Screen::Chat(id));
                    }
                }
            },
            crate::Effect::Action(Action::Escape) => match state.mode {
                Mode::Rename => {
                    state.mode = Mode::List;
                    reset_hover_focus(state);
                }
                // 搜索栏的 Esc 只退出这一栏：先清词，再回列表，最后才离开会话屏
                Mode::List if state.filter.is_focused() => {
                    leave_search(state);
                }
                Mode::List => outcome.back(),
            },
            crate::Effect::Action(Action::PageUp) => {
                move_vertical(state, app, -10);
            }
            crate::Effect::Action(Action::PageDown) => {
                move_vertical(state, app, 10);
            }
            crate::Effect::Action(Action::ScrollUp) => {
                scroll_list(state, app, -1);
            }
            crate::Effect::Action(Action::ScrollDown) => {
                scroll_list(state, app, 1);
            }
            crate::Effect::Action(Action::Edit(_)) => {
                edit_active(state, effect, &mut outcome);
            }
            crate::Effect::Action(_) => {}
            crate::Effect::Key(key) => {
                handle_key(state, app, *key, &mut outcome);
            }
            crate::Effect::Hit { id, count, .. } => {
                if let Some(name) = id.strip_prefix("hint:sessions:") {
                    handle_hint(state, app, name, &mut outcome);
                    continue;
                }
                if id.starts_with("sessions-row:") {
                    let listing = Listing::new(app, state);
                    // 会话列表是双击进入：单击只把选中挪到指针下那一行。
                    // 行是自绘文本，不在选词范围，双击不会被选词吞掉
                    if let Some((index, entered)) = click_row(
                        &mut state.cursor,
                        id,
                        "sessions-row:",
                        listing.visible.len(),
                        *count,
                        ClickEntry::Double,
                    ) {
                        if entered
                            && let Some(item) = listing
                                .visible
                                .get(index)
                                .map(|position| &listing.items[*position])
                        {
                            outcome.open(Screen::Chat(item.id.clone()));
                        }
                        state.group_hover = None;
                        state.filter.unfocus();
                        state.focus = Pane::List;
                    }
                    continue;
                }
                match hit_target(id) {
                    Hit::Group(index) => {
                        select_group(state, app, index);
                        state.filter.unfocus();
                        state.focus = Pane::Rail;
                    }
                    Hit::Rail => {
                        state.filter.unfocus();
                        state.focus = Pane::Rail;
                    }
                    Hit::List => {
                        state.filter.unfocus();
                        state.focus = Pane::List;
                    }
                    Hit::New => outcome.actions.push(UiAction::NewSession {
                        model: None,
                        agent: None,
                        effort: None,
                    }),
                    Hit::Other => {}
                }
            }
            crate::Effect::Paste(paste) => match state.mode {
                Mode::Rename => {
                    state.rename.paste(&paste.text);
                }
                Mode::List if state.filter.is_focused() => {
                    state.filter.editor_mut().paste(&paste.text);
                    state.cursor.reset();
                }
                Mode::List => {}
            },
            crate::Effect::Caret { .. } => {
                edit_active(state, effect, &mut outcome);
            }
            // 拖选只建选区，右键复制（与对话屏同一条出口）
            crate::Effect::CopyText(text) => outcome.actions.push(UiAction::Copy(text.clone())),
            crate::Effect::CopyRefused(_) => {}
            crate::Effect::SelectionChanged
            | crate::Effect::CopyFocus
            | crate::Effect::ControlC
            | crate::Effect::Mouse(_)
            | crate::Effect::Press { .. } => {}
            // 滚轮滚指针所在的那一栏：左栏滚工作区窗口，其余滚会话列表
            crate::Effect::Scroll { target, lines, .. } => {
                let rail = target
                    .as_deref()
                    .is_some_and(|id| id == "sessions-rail" || id.starts_with("sessions-group:"));
                if rail {
                    scroll_rail(state, app, lines.signum());
                } else {
                    scroll_list(state, app, lines.signum());
                }
            }
            crate::Effect::Hover(target) => {
                handle_hover(state, app, target.as_deref());
            }
            crate::Effect::Focus(_)
            | crate::Effect::Resize { .. }
            | crate::Effect::Drag { .. }
            | crate::Effect::SelectionDrag { .. }
            | crate::Effect::DragOver { .. }
            | crate::Effect::Drop { .. }
            | crate::Effect::DragCancel => {}
        }
    }
    follow_trace(state, app, &mut outcome);
    outcome
}

/// 轨迹面板跟着列表的选中项走
///
/// 键盘收在面板里时宿主屏收不到消息，跟随自然停下；这一批已经动过结构
/// （开合面板、退栈、开屏或会话消失）就不再补一刀，免得面板被挂到换过宿
/// 主的屏上，或刚收起又被选中项拉回来
fn follow_trace(state: &mut SessionsView, app: &AppState, outcome: &mut Outcome) {
    if outcome.ops.iter().any(|op| {
        matches!(
            op,
            Op::Open { .. }
                | Op::Back
                | Op::Close(_)
                | Op::SessionGone(_)
                | Op::OpenInset { .. }
                | Op::CloseInset { .. }
        )
    }) {
        return;
    }
    let Some(plan) = state.trace().cloned() else {
        return;
    };
    let Some(id) = selected_id(app, state) else {
        return;
    };
    let want = Screen::Trajectory(id);
    if plan.screen == want {
        return;
    }
    outcome.open_inset(want, plan.slot);
}

/// 底栏按钮：与对应按键走同一个落点。能力门禁已由提示的显隐把住，
/// 拿不到选中项时什么也不做
fn handle_hint(
    state: &mut SessionsView,
    app: &AppState,
    name: &str,
    outcome: &mut Outcome,
) -> bool {
    match name {
        "new" if app.has(caps::SESSIONS_CREATE) => {
            outcome.actions.push(UiAction::NewSession {
                model: None,
                agent: None,
                effort: None,
            });
            false
        }
        "interrupt" if app.has(caps::SESSIONS_INTERRUPT) => {
            let Some(id) = selected_id(app, state) else {
                return false;
            };
            outcome.confirm(crate::popups::ConfirmOverlay::interrupt(id));
            true
        }
        "delete" if app.has(caps::SESSIONS_DELETE) => {
            let Some(id) = selected_id(app, state) else {
                return false;
            };
            outcome.confirm(crate::popups::ConfirmOverlay::delete(id));
            true
        }
        "rename" if app.has(caps::SESSIONS_TITLE) => {
            let Some(item) = selected_item(app, state) else {
                return false;
            };
            state.rename.clear();
            state.rename.insert_text(&item.title);
            state.mode = Mode::Rename;
            reset_hover_focus(state);
            true
        }
        "trace" => toggle_trace(state, app, outcome),
        "focus" => cycle_focus(state, false),
        // 与 Esc 同一条出口：搜索栏聚焦时先清词回列表，再点一次才离开
        "back" if state.filter.is_focused() => {
            leave_search(state);
            true
        }
        "back" => {
            outcome.back();
            false
        }
        _ => false,
    }
}

/// 上一帧命中区 id 的分发结果；下标只对那份命中表有效
enum Hit {
    Group(usize),
    Rail,
    List,
    New,
    Other,
}

fn hit_target(id: &str) -> Hit {
    if let Some(index) = parse_row(id, "sessions-group:") {
        return Hit::Group(index);
    }
    match id {
        "sessions-rail" => Hit::Rail,
        "sessions-list" => Hit::List,
        "sessions-new" => Hit::New,
        _ => Hit::Other,
    }
}

/// 搜索与重命名的编辑：点击落点、编辑命令与粘贴都落到当前输入位
fn edit_active(state: &mut SessionsView, effect: &crate::Effect, outcome: &mut Outcome) -> bool {
    // 点到搜索框就切到搜索栏：先聚焦再落点，与「点哪激活哪」一致
    if let crate::Effect::Caret { point, .. } = effect
        && point.region == SEARCH_REGION
        && state.mode == Mode::List
    {
        state.filter.focus();
    }
    let (region, window, editor) = match state.mode {
        Mode::Rename => (RENAME_REGION, state.rename_window, &mut state.rename),
        Mode::List if state.filter.is_focused() => (
            SEARCH_REGION,
            state.filter.window(),
            state.filter.editor_mut(),
        ),
        Mode::List => return false,
    };
    // 别的输入位的落点不归这一格管
    if let crate::Effect::Caret { point, .. } = effect
        && point.region != region
    {
        return false;
    }
    let target = CaretTarget {
        region,
        window,
        len: editor.text().len(),
    };
    // 剪切（Kill 选区）与 Ctrl+C 同一条出口：文本交给前端写系统剪贴板
    let cut = match effect {
        crate::Effect::Action(Action::Edit(command)) => cut_text(command, editor),
        _ => None,
    };
    if !apply_edit(effect, editor, Some(target)) {
        return false;
    }
    if let Some(text) = cut {
        outcome.actions.push(UiAction::Copy(text));
    }
    true
}

/// 悬停只改工作区与列表的高亮底色；键盘焦点由点击决定，指针路过不夺走 ↑↓
fn handle_hover(state: &mut SessionsView, app: &AppState, target: Option<&str>) -> bool {
    if state.editing() {
        let mut changed = state.cursor.clear_hover();
        changed |= state.group_hover.take().is_some();
        return changed;
    }
    let listing = Listing::new(app, state);
    let (row, group) = match target {
        Some(id) if id.starts_with("sessions-group:") => {
            (None, row_index(id, "sessions-group:", listing.groups.len()))
        }
        Some(id) => (row_index(id, "sessions-row:", listing.visible.len()), None),
        None => (None, None),
    };
    let mut changed = state.cursor.set_hover(row, listing.visible.len());
    changed |= state.group_hover != group;
    state.group_hover = group;
    changed
}

/// 确认一个工作区：换选中、把会话列表拉回顶部，悬停留在鼠标下那一行
fn select_group(state: &mut SessionsView, app: &AppState, index: usize) -> bool {
    let listing = Listing::new(app, state);
    let Some(group) = listing.groups.get(index) else {
        return false;
    };
    let key = group.key.clone();
    let mut changed = state.cursor.reset();
    changed |= state.group.as_deref() != Some(key.as_str());
    changed |= state.group_hover != Some(index);
    state.group = Some(key);
    state.group_hover = Some(index);
    changed
}
