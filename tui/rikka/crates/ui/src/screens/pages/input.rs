//! 只读页的输入：滚动、返回与全局导航

use tui_input::{KeyCode, KeyEvent, Keymap};
use tui_shell::Action;
use tui_shell::{AppState, SessionEntry};

use super::{BACK_HIT, Page, PageState, lines};
use crate::KernelEntry;
use crate::Outcome;

pub fn handle(
    state: &mut PageState,
    app: &AppState,
    kind: Page,
    effects: &[crate::Effect],
    keymap: &Keymap<Action>,
    session: Option<&SessionEntry>,
    kernels: &[KernelEntry],
) -> Outcome {
    let mut outcome = Outcome::default();
    for effect in effects {
        match effect {
            tui_input::InputEffect::Action(Action::Escape) => {
                outcome.back();
            }
            tui_input::InputEffect::Action(Action::ScrollUp) => {
                scroll(state, app, kind, -1, keymap, session, kernels)
            }
            tui_input::InputEffect::Action(Action::ScrollDown) => {
                scroll(state, app, kind, 1, keymap, session, kernels)
            }
            tui_input::InputEffect::Action(Action::PageUp) => {
                let page = i32::from(state.last_viewport.max(1));
                scroll(state, app, kind, -page, keymap, session, kernels);
            }
            tui_input::InputEffect::Action(Action::PageDown) => {
                let page = i32::from(state.last_viewport.max(1));
                scroll(state, app, kind, page, keymap, session, kernels);
            }
            // 只读页只有底栏的返回按钮可点，其余命中不了
            tui_input::InputEffect::Action(_) => {}
            tui_input::InputEffect::Hit { id, .. } => {
                if id == BACK_HIT {
                    outcome.back();
                }
            }
            tui_input::InputEffect::Key(key) => handle_key(
                state,
                app,
                kind,
                *key,
                keymap,
                session,
                kernels,
                &mut outcome,
            ),
            tui_input::InputEffect::Scroll { lines, .. } => {
                scroll(state, app, kind, *lines, keymap, session, kernels)
            }
            tui_input::InputEffect::Paste(_)
            | tui_input::InputEffect::Caret { .. }
            | tui_input::InputEffect::CopyText(_) => {}
            tui_input::InputEffect::SelectionChanged
            | tui_input::InputEffect::CopyRefused(_)
            | tui_input::InputEffect::CopyFocus
            | tui_input::InputEffect::ControlC
            | tui_input::InputEffect::Mouse(_)
            | tui_input::InputEffect::Press { .. }
            | tui_input::InputEffect::Drag { .. }
            | tui_input::InputEffect::SelectionDrag { .. }
            | tui_input::InputEffect::Hover(_)
            | tui_input::InputEffect::Focus(_)
            | tui_input::InputEffect::Resize { .. }
            | tui_input::InputEffect::DragOver { .. }
            | tui_input::InputEffect::Drop { .. }
            | tui_input::InputEffect::DragCancel => {}
        }
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
fn handle_key(
    state: &mut PageState,
    app: &AppState,
    kind: Page,
    key: KeyEvent,
    keymap: &Keymap<Action>,
    session: Option<&SessionEntry>,
    kernels: &[KernelEntry],
    outcome: &mut Outcome,
) {
    if crate::global_navigation(key, outcome) {
        return;
    }
    match key.code {
        KeyCode::Up => scroll(state, app, kind, -1, keymap, session, kernels),
        KeyCode::Down => scroll(state, app, kind, 1, keymap, session, kernels),
        KeyCode::PageUp => scroll(
            state,
            app,
            kind,
            -i32::from(state.last_viewport.max(1)),
            keymap,
            session,
            kernels,
        ),
        KeyCode::PageDown => scroll(
            state,
            app,
            kind,
            i32::from(state.last_viewport.max(1)),
            keymap,
            session,
            kernels,
        ),
        KeyCode::Esc => outcome.back(),
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn scroll(
    state: &mut PageState,
    app: &AppState,
    kind: Page,
    delta: i32,
    keymap: &Keymap<Action>,
    session: Option<&SessionEntry>,
    kernels: &[KernelEntry],
) {
    let total = u32::try_from(lines(app, kind, keymap, session, kernels).len()).unwrap_or(u32::MAX);
    let viewport = u32::from(state.last_viewport.max(1));
    let max = total.saturating_sub(viewport);
    let next = if delta < 0 {
        state.offset.saturating_sub(delta.unsigned_abs())
    } else {
        state.offset.saturating_add(delta as u32)
    };
    state.offset = next.min(max);
}
